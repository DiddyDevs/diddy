//! Plain-data view of a room timeline.
//!
//! The UI never sees `matrix_sdk_ui::timeline` types. This module defines the
//! DTOs it receives and converts the SDK's items and `VectorDiff`s into them.
//! The conversion is split into small pure functions so the wording and the
//! mapping rules can be unit-tested without a homeserver.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use crate::message_actions::{
    self, MessageRelations, ReplyPreview, ReplyState, SNIPPET_CHARS, quote_snippet,
};
use crate::private_reply::{shown_quote, take_quote};
use crate::quotes::{Original, Originals};
use crate::slots::Place;
use crate::state_text;
use crate::trust::refresh::{Changed, Key, Marks};
use crate::trust::{self, TrustReason, TrustWarning};
use matrix_sdk::Room;
use matrix_sdk::ruma::events::call::member::CallMemberEventContent;
use matrix_sdk::ruma::events::relation::RelationType;
use matrix_sdk::ruma::events::room::member::RoomMemberEventContent;
use matrix_sdk::ruma::events::room::message::{MessageFormat, MessageType, Relation};
use matrix_sdk::ruma::events::{
    AnySyncMessageLikeEvent, AnySyncStateEvent, AnySyncTimelineEvent, StateEventContentChange,
    StateEventType, SyncStateEvent,
};
use matrix_sdk::ruma::{EventId, OwnedEventId, OwnedUserId, UserId};
use matrix_sdk::store::StateStoreExt as _;
use matrix_sdk_base::crypto::types::events::UtdCause;
use matrix_sdk_base::store::QueueWedgeError;
use matrix_sdk_ui::eyeball_im::{Vector, VectorDiff};
use matrix_sdk_ui::timeline::{
    AnyOtherStateEventContentChange, EncryptedMessage, EventSendState, EventTimelineItem,
    MsgLikeKind, PollState, Timeline, TimelineDetails, TimelineItem as SdkItem,
    TimelineItemContent, VirtualTimelineItem,
};
use tokio::sync::broadcast;

/// A user as shown next to messages and receipts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserRef {
    pub id: String,
    /// Display name, or the local part of the Matrix ID if none is known.
    pub name: String,
    /// MXC URI of the avatar, where the timeline knows it (senders).
    pub avatar_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageStyle {
    Text,
    Notice,
    Emote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EventContent {
    Message {
        style: MessageStyle,
        /// Plain text, always set.
        body: String,
        /// HTML version of the message, if the sender provided one.
        formatted_html: Option<String>,
        edited: bool,
    },
    /// An image, sticker, video, audio clip or file.
    Media(Box<crate::media_message::MediaContent>),
    /// A poll and its votes (#105).
    Poll(Box<crate::polls::PollContent>),
    /// Message types we cannot show yet as one line.
    Placeholder(String),
    /// A message type or event this client does not know.
    Unsupported,
    /// A location, from `m.location` or a live location share.
    Location { geo_uri: String, live: bool },
    /// Deleted by its sender, with the reason if one was given.
    Redacted { reason: Option<String> },
    /// The event cannot be decrypted.
    UnableToDecrypt { why: Undecryptable },
    /// Membership and other state changes as one line, e.g. "Alice joined the room".
    State(crate::state_text::StateContent),
}

/// Why a message cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undecryptable {
    /// The key may still arrive.
    WaitingForKey,
    Failed,
    /// Refused: the sending device is not verified by its owner.
    UnsignedDevice,
    /// Refused: nothing is known about the sending device.
    UnknownDevice,
    /// Refused: the sender's identity changed after we verified it.
    VerificationViolation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendState {
    /// Remote events and local echoes the server has acknowledged.
    Sent,
    /// A local echo that is queued or in flight.
    Sending,
    /// It did not go out for a reason that passes, such as a lost connection.
    /// Diddy keeps trying (`send_retry`), so nobody has to do anything.
    Waiting,
    /// It does not go out by itself.
    Failed {
        error: String,
        /// Verifying this session fixes it.
        verify: bool,
    },
}

/// What kind of event an item is, for the timeline settings that hide some
/// of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EventCategory {
    /// Messages, stickers, polls and messages that could not be decrypted.
    #[default]
    Message,
    /// Joins, leaves, invites, kicks and bans.
    Membership,
    /// Display name and avatar changes.
    Profile,
    /// The room's name, topic and avatar.
    RoomDetails,
    /// A call starting, and someone joining or leaving one.
    Call,
    Hidden,
}

/// The settings that decide which timeline items are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineFilter {
    pub hide_membership: bool,
    pub hide_profile: bool,
    pub show_hidden: bool,
    /// Messages sent before this have outlived the room's retention time
    /// (see [`crate::retention`]); `None` while nothing expires.
    pub expired_before_ms: Option<u64>,
}

impl TimelineFilter {
    /// Draws every event, for views the settings do not apply to.
    pub const SHOW_ALL: Self = Self {
        hide_membership: false,
        hide_profile: false,
        show_hidden: true,
        expired_before_ms: None,
    };

    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self {
            hide_membership: settings.hide_membership_events,
            hide_profile: settings.hide_profile_events,
            show_hidden: settings.show_hidden_events,
            expired_before_ms: None,
        }
    }

    pub fn shows(&self, event: &EventItem) -> bool {
        // A command a bot card's button typed; the card shows what it did.
        if event.card_action || event.expired(self.expired_before_ms) {
            return false;
        }
        if matches!(event.content, EventContent::Redacted { .. }) {
            return self.show_hidden;
        }
        match event.category {
            EventCategory::Membership => !self.hide_membership,
            EventCategory::Profile => !self.hide_profile,
            EventCategory::Hidden => self.show_hidden,
            EventCategory::Message | EventCategory::RoomDetails | EventCategory::Call => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventItem {
    /// Set once the server accepted the event.
    pub event_id: Option<String>,
    /// Set while the item is a local echo; used to retry or abort a send.
    pub transaction_id: Option<String>,
    pub sender: UserRef,
    pub timestamp_ms: u64,
    pub is_own: bool,
    pub send_state: SendState,
    /// Other users whose read receipt sits on this event, most recent first.
    pub read_receipts: Vec<UserRef>,
    pub content: EventContent,
    pub category: EventCategory,
    /// A state event: room history that message retention never takes away.
    pub is_state: bool,
    /// The message mentions the signed-in user or the whole room (`m.mentions`).
    pub mentions_me: bool,
    /// A card drawn in place of the message's text (bot and music cards).
    pub card: Option<Arc<MessageCard>>,
    /// A command a bot card's button sent (`!pause`): hidden in the timeline,
    /// the card itself changes instead.
    pub card_action: bool,
    /// What the message's encryption does not vouch for; see
    /// [`trust::warning_at`] before showing it.
    pub trust: Option<TrustWarning>,
    /// The state event that first turned on the room's encryption.
    pub turns_on_encryption: bool,
    /// The message was sent encrypted, whether it can be read or not.
    pub encrypted: bool,
    /// Reactions, the quoted message and thread information.
    pub relations: MessageRelations,
}

impl EventItem {
    /// Whether this message has outlived the room's retention time. State
    /// events never expire, and neither does what the server does not have
    /// yet (a message still being sent, or one that failed to send).
    pub fn expired(&self, expired_before_ms: Option<u64>) -> bool {
        !self.is_state
            && self.event_id.is_some()
            && crate::retention::is_expired(self.timestamp_ms, expired_before_ms)
    }
}

/// A card that stands in for a message's text; every other client shows the
/// plain `body`.
#[derive(Clone, Debug, PartialEq)]
pub enum MessageCard {
    /// `dev.diddy.card`, sent by bots.
    Bot(crate::bot_card::BotCard),
    /// `app.diddy.music`, a song shared from a phone.
    Music(crate::music_card::MusicCard),
}

// The parsers only let finite numbers through, so equality is total.
impl Eq for MessageCard {}

/// What a text message's content adds beyond its text: a card, and whether
/// it is a hidden card command. `content` is the event's content JSON, or the
/// `m.new_content` of its latest edit.
pub fn message_extras(content: &serde_json::Value) -> (Option<MessageCard>, bool) {
    let msgtype = content.get("msgtype").and_then(serde_json::Value::as_str);
    let card = match msgtype {
        Some("m.text" | "m.notice") => crate::bot_card::parse_bot_card(content)
            .map(MessageCard::Bot)
            .or_else(|| {
                (msgtype == Some("m.text"))
                    .then(|| crate::music_card::parse_music_card(content))
                    .flatten()
                    .map(MessageCard::Music)
            }),
        _ => None,
    };
    (card, crate::bot_card::is_card_action_message(content))
}

/// The content of the latest version of an event: the `m.new_content` of an
/// edit, or the event's own content. `None` unless it can carry a card.
fn latest_content(raw: &str) -> Option<serde_json::Value> {
    // Most messages have neither key; skip parsing them.
    if !raw.contains(crate::bot_card::CARD_KEY)
        && !raw.contains(crate::bot_card::CARD_ACTION_KEY)
        && !raw.contains(crate::music_card::MUSIC_KEY)
    {
        return None;
    }
    let mut event: serde_json::Value = serde_json::from_str(raw).ok()?;
    let content = event.get_mut("content")?.take();
    Some(match content.get("m.new_content") {
        Some(new) if new.is_object() => new.clone(),
        _ => content,
    })
}

// Events dominate the list, so boxing them would add an allocation to the common case.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Event(EventItem),
    /// Start of a day; the timestamp is some moment on that day.
    DateDivider {
        timestamp_ms: u64,
    },
    /// Everything above has been read.
    ReadMarker,
    /// The beginning of the room has been reached.
    TimelineStart,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineItem {
    /// Stable for the lifetime of the item, also across local → remote echo.
    pub id: String,
    pub kind: ItemKind,
}

/// One change to the item list, mirroring `eyeball_im::VectorDiff`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineDiff {
    Append(Vec<TimelineItem>),
    Clear,
    PushFront(TimelineItem),
    PushBack(TimelineItem),
    PopFront,
    PopBack,
    Insert { index: usize, item: TimelineItem },
    Set { index: usize, item: TimelineItem },
    Remove { index: usize },
    Truncate { length: usize },
    Reset(Vec<TimelineItem>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TimelineUpdate {
    /// All items; sent right after a room is opened. `around`: they are not the
    /// newest ones but those around an event, see [`crate::Core::open_room_at`].
    Snapshot {
        items: Vec<TimelineItem>,
        around: bool,
        /// The newest event read, or the closest one the timeline shows before it. It may not
        /// be among `items`.
        read_up_to: Option<String>,
    },
    /// Changes in the order they must be applied.
    Diffs(Vec<TimelineDiff>),
    /// How old a message may get before it is hidden, in milliseconds;
    /// `None` keeps everything. Sent before the snapshot and on every change.
    Retention(Option<u64>),
}

/// Resolves display names for users, caching them for the open timeline.
///
/// The SDK hands out names for message senders but not for read receipts, and
/// asking the member store once per user keeps mapping cheap.
pub(crate) struct NameCache {
    room: Room,
    own_user_id: OwnedUserId,
    names: HashMap<OwnedUserId, String>,
    /// MXC avatars of those users, where they have one.
    avatars: HashMap<OwnedUserId, String>,
    /// The messages quoted here that the timeline does not have: what was
    /// loaded of them, those still to load, and all that were asked for, so
    /// each is requested once.
    originals: Originals,
    wanted_originals: Vec<(Place, OwnedEventId)>,
    requested_originals: HashSet<OwnedEventId>,
    /// Ended polls, checked against MSC3381's rule on who may end them, which
    /// the SDK does not apply: the end the SDK took, and the poll counted
    /// again where that end does not count.
    polls: HashMap<OwnedEventId, (u64, Option<crate::polls::PollContent>)>,
    /// Stable `m.poll.start` polls, which the SDK does not read: who sent
    /// each, the poll without votes, and the poll counted from its votes and
    /// ends in the room.
    stable_polls: HashMap<
        OwnedEventId,
        (
            OwnedUserId,
            crate::polls::PollContent,
            crate::polls::PollContent,
        ),
    >,
    /// Stable polls whose count changed since the last batch of diffs; their
    /// items are drawn again by [`Self::refresh_stable_polls`].
    changed_polls: Vec<OwnedEventId>,
    /// The room's main timeline, if this one has only a part of the history,
    /// and what is known of when its messages without encryption were sent;
    /// see [`trust`].
    main: Option<Weak<Timeline>>,
    encrypted_since: Option<u64>,
    clear: HashMap<OwnedEventId, trust::Sent>,
    /// What the SDK says by now about the messages with a mark.
    marks: Marks,
}

/// The users of `wanted` whose name is not cached yet, each once, in order.
fn missing_users(
    cached: &HashMap<OwnedUserId, String>,
    wanted: &[OwnedUserId],
) -> Vec<OwnedUserId> {
    let mut seen = HashSet::new();
    wanted
        .iter()
        .filter(|user_id| !cached.contains_key(*user_id) && seen.insert(*user_id))
        .cloned()
        .collect()
}

/// A room member's name and avatar as `RoomMember` gives them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MemberProfile {
    /// `None` for a member without a display name.
    pub(crate) name: Option<String>,
    pub(crate) avatar_url: Option<String>,
}

/// The profiles of the `users` the store has a member event for in `room`,
/// with two store reads for all of them; users without one are left out.
/// `Room::get_member_no_sync` takes five reads per user. `None` on a store
/// error.
pub(crate) async fn member_profiles(
    room: &Room,
    users: &[OwnedUserId],
) -> Option<HashMap<OwnedUserId, MemberProfile>> {
    if users.is_empty() {
        return Some(HashMap::new());
    }
    let client = room.client();
    let store = client.state_store();
    let room_id = room.room_id();
    let (events, profiles) = futures_util::future::join(
        store.get_state_events_for_keys_static::<RoomMemberEventContent, _, _>(room_id, users),
        store.get_profiles(room_id, users),
    )
    .await;
    let (Ok(events), Ok(profiles)) = (events, profiles) else {
        return None;
    };
    let mut out = HashMap::with_capacity(events.len());
    for raw in events {
        let Ok(event) = raw.deserialize() else {
            continue;
        };
        let user_id = event.user_id();
        // As `RoomMember`: the member's own latest profile where the store
        // has one (a cleared name stays cleared), else the member event.
        let profile = match profiles.get(user_id) {
            Some(profile) => MemberProfile {
                name: crate::visible_text::clean_name(profile.content.displayname.as_deref()),
                avatar_url: profile.content.avatar_url.as_ref().map(ToString::to_string),
            },
            None => MemberProfile {
                name: crate::visible_text::clean_name(event.displayname_value()),
                avatar_url: event.avatar_url().map(ToString::to_string),
            },
        };
        out.insert(user_id.to_owned(), profile);
    }
    Some(out)
}

/// Each user of `users` once, in the order they first appear.
pub(crate) fn distinct_users<'a>(users: impl IntoIterator<Item = &'a UserId>) -> Vec<OwnedUserId> {
    let mut seen = HashSet::new();
    users
        .into_iter()
        .filter(|user_id| seen.insert(*user_id))
        .map(ToOwned::to_owned)
        .collect()
}

impl NameCache {
    pub(crate) fn new(room: Room) -> Self {
        Self {
            own_user_id: room.own_user_id().to_owned(),
            room,
            names: HashMap::new(),
            avatars: HashMap::new(),
            originals: Originals::default(),
            wanted_originals: Vec::new(),
            requested_originals: HashSet::new(),
            polls: HashMap::new(),
            stable_polls: HashMap::new(),
            changed_polls: Vec::new(),
            main: None,
            encrypted_since: None,
            clear: HashMap::new(),
            marks: Marks::default(),
        }
    }

    /// For a timeline that has only a part of the history: a thread, or the
    /// view around a linked message.
    pub(crate) fn for_part(room: Room, main: &Arc<Timeline>) -> Self {
        Self {
            main: Some(Arc::downgrade(main)),
            ..Self::new(room)
        }
    }

    pub(crate) fn room(&self) -> &Room {
        &self.room
    }

    /// With the quoted messages that were loaded for this timeline before.
    pub(crate) fn with_originals(self, originals: Originals) -> Self {
        Self { originals, ..self }
    }

    /// Quoted messages that get deleted from now on. Tell
    /// [`Self::show_original`] of each.
    pub(crate) fn deleted_originals(&self) -> broadcast::Receiver<OwnedEventId> {
        self.originals.deletions()
    }

    /// The quoted messages to load, and where to put them. Tell
    /// [`Self::show_original`] of each.
    pub(crate) fn take_wanted_originals(&mut self) -> (Vec<(Place, OwnedEventId)>, Originals) {
        let wanted = std::mem::take(&mut self.wanted_originals);
        if !wanted.is_empty() {
            self.originals.watch(&self.room);
        }
        (wanted, self.originals.clone())
    }

    /// Asks again for the quoted messages that did not load, once there is
    /// nothing else to load: they may fail again, and take long for it.
    pub(crate) fn want_failed_originals(&mut self) {
        for id in self.originals.failed() {
            if !self
                .wanted_originals
                .iter()
                .any(|(_, wanted)| *wanted == id)
            {
                self.requested_originals.insert(id.clone());
                self.wanted_originals.push((Place::OLDEST, id));
            }
        }
    }

    /// What was loaded of the message `event` quotes.
    fn original(&self, event: &EventTimelineItem) -> Option<Option<Original>> {
        self.originals
            .get(message_actions::missing_original(event)?)
    }

    /// The keys to ask about the marks of `event` with: its own, and that of
    /// the message it quotes.
    fn mark_keys(&self, event: &EventTimelineItem) -> impl Iterator<Item = Key> + use<> {
        let quoted = match self.original(event).flatten().map(|quoted| quoted.trust) {
            Some(trust::Known::Marked(key)) => Some(key),
            _ => None,
        };
        mark_key(event).into_iter().chain(quoted)
    }

    /// What stands above a reply whose original is not in the timeline.
    fn quote_of(&self, event: &EventTimelineItem) -> Option<ReplyState> {
        let Some(original) = self.original(event)? else {
            return Some(ReplyState::Unavailable);
        };
        Some(message_actions::quoted(
            &original.event,
            self.warning_of(&original.trust),
            &|user| self.cached(user).name,
            &|user| self.cached(user).avatar_url,
        ))
    }

    /// The quote of a private reply, if it is shown as one: `content` is then
    /// left with the answer alone.
    fn private_quote_of(
        &self,
        event: &EventTimelineItem,
        content: &mut EventContent,
    ) -> Option<ReplyPreview> {
        let EventContent::Message {
            body,
            formatted_html,
            ..
        } = content
        else {
            return None;
        };
        let (quote, own_body, own_html) = take_quote(body, formatted_html.as_deref())?;
        let room = self.room.room_id().as_str();
        if !shown_quote(&quote, event.is_own(), self.own_user_id.as_str(), room) {
            return None;
        }
        let user = UserId::parse(&quote.sender_id).ok()?;
        *body = own_body;
        *formatted_html = own_html;
        let sender = self.names.get(&user).cloned().unwrap_or_else(|| {
            crate::visible_text::clean_name(Some(&quote.sender))
                .unwrap_or_else(|| fallback_name(user.as_str()))
        });
        Some(ReplyPreview {
            event_id: quote.event_id,
            state: ReplyState::Ready {
                sender,
                sender_avatar: self.avatars.get(&user).cloned(),
                sender_id: quote.sender_id,
                snippet: quote_snippet(&quote.snippet, SNIPPET_CHARS),
                // Of the original only the quote is known.
                sent_ms: u64::from(event.timestamp().0),
                trust: None,
            },
            elsewhere: Some(quote.room_id),
        })
    }

    fn warning_of(&self, known: &trust::Known) -> Option<TrustWarning> {
        match known {
            trust::Known::Marked(key) => self.marks.warning(key),
            trust::Known::Fixed(warning) => *warning,
        }
    }

    /// The warning by now of a message that is not in the timeline.
    pub(crate) async fn look_up_warning(&mut self, known: &trust::Known) -> Option<TrustWarning> {
        if let trust::Known::Marked(key) = known {
            for key in self.marks.unknown([key.clone()]) {
                self.ask_about(&key).await;
            }
        }
        self.warning_of(known)
    }

    pub(crate) async fn resolve(&mut self, user_id: &UserId) -> String {
        if let Some(name) = self.names.get(user_id) {
            return name.clone();
        }
        let name = match self.room.get_member_no_sync(user_id).await {
            Ok(Some(member)) => {
                if let Some(avatar) = member.avatar_url() {
                    self.avatars.insert(user_id.to_owned(), avatar.to_string());
                }
                crate::visible_text::clean_name(member.display_name())
                    .unwrap_or_else(|| fallback_name(user_id.as_str()))
            }
            _ => fallback_name(user_id.as_str()),
        };
        self.names.insert(user_id.to_owned(), name.clone());
        name
    }

    /// Looks up the names and avatars of `wanted` that are not cached yet with
    /// [`member_profiles`]: two store reads for all of them, where
    /// [`Self::resolve`] takes five per user (member event, profile, power
    /// levels, display-name ambiguity, ignored users), one user after the
    /// other. Users the store has no member event for get the fallback name,
    /// as from [`Self::resolve`]; on a store error nothing is cached and
    /// [`Self::resolve`] looks each up as before.
    pub(crate) async fn prefetch(&mut self, wanted: &[OwnedUserId]) {
        let missing = missing_users(&self.names, wanted);
        if missing.is_empty() {
            return;
        }
        let Some(profiles) = member_profiles(&self.room, &missing).await else {
            return;
        };
        for user_id in missing {
            let (name, avatar) = match profiles.get(&user_id) {
                Some(profile) => (profile.name.clone(), profile.avatar_url.clone()),
                None => (None, None),
            };
            if let Some(avatar) = avatar {
                self.avatars.insert(user_id.clone(), avatar);
            }
            let name = name.unwrap_or_else(|| fallback_name(user_id.as_str()));
            self.names.insert(user_id, name);
        }
    }

    fn related_users(&self, event: &EventTimelineItem) -> Vec<OwnedUserId> {
        let mut users = message_actions::related_users(event);
        users.extend(
            self.original(event)
                .flatten()
                .map(|quoted| quoted.event.sender),
        );
        users
    }

    /// Collects user IDs referenced by `items` that are not yet in `self.names`.
    fn collect_missing_users<'a>(
        &self,
        items: impl IntoIterator<Item = &'a Arc<SdkItem>>,
        wanted: &mut Vec<OwnedUserId>,
    ) {
        for event in items.into_iter().filter_map(|item| item.as_event()) {
            if !matches!(event.sender_profile(), TimelineDetails::Ready(_))
                && !self.names.contains_key(event.sender())
            {
                wanted.push(event.sender().to_owned());
            }
            for user_id in event.read_receipts().keys() {
                if !self.names.contains_key(user_id) {
                    wanted.push(user_id.clone());
                }
            }
            for user_id in self.related_users(event) {
                if !self.names.contains_key(&user_id) {
                    wanted.push(user_id);
                }
            }
        }
    }

    /// Looks up the names that items need but the SDK did not provide: receipt
    /// users and senders whose profile is not loaded yet.
    async fn warm_up<'a>(&mut self, items: impl IntoIterator<Item = &'a Arc<SdkItem>>) {
        let items: Vec<&Arc<SdkItem>> = items.into_iter().collect();
        let mut wanted = Vec::new();
        self.collect_missing_users(items.iter().copied(), &mut wanted);
        if !wanted.is_empty() {
            self.prefetch(&wanted).await;
        }
        self.date_clear_messages(&items).await;
        let events = items.iter().filter_map(|item| item.as_event());
        let marked: Vec<_> = events.flat_map(|event| self.mark_keys(event)).collect();
        for key in self.marks.unknown(marked) {
            self.ask_about(&key).await;
        }
        for user in wanted {
            if !self.names.contains_key(&user) {
                let _ = self.resolve(&user).await;
            }
        }
        for item in items {
            if let Some(event) = item.as_event() {
                if let (Some(event_id), Some(poll)) = (event.event_id(), poll_state(event)) {
                    self.check_poll(event_id, event.sender(), poll).await;
                }
                if let (Some(event_id), Some(poll)) = (event.event_id(), stable_poll_start(event)) {
                    if !self.stable_polls.contains_key(event_id) {
                        let counted = self
                            .count_stable_poll(event_id, event.sender(), poll.clone())
                            .await;
                        self.stable_polls.insert(
                            event_id.to_owned(),
                            (event.sender().to_owned(), poll, counted),
                        );
                    }
                } else if let Some(poll_id) = stable_poll_relation_target(event) {
                    self.recount_stable_poll(&poll_id).await;
                }
                if let Some(quoted) = message_actions::missing_original(event)
                    && self.original(event).is_none()
                    && self.requested_originals.insert(quoted.to_owned())
                {
                    self.wanted_originals
                        .push((Place::take(), quoted.to_owned()));
                }
            }
        }
    }

    /// Finds out when the messages without encryption among `items` were sent,
    /// as far as a part of the history can tell.
    async fn date_clear_messages(&mut self, items: &[&Arc<SdkItem>]) {
        let Some(main) = &self.main else {
            return;
        };
        let clear: Vec<_> = items
            .iter()
            .filter_map(|item| item.as_event())
            .filter(|event| !is_state_content(event.content()))
            .filter(|event| trust::is_clear(event.get_shield(false)))
            .filter_map(|event| Some((event.event_id()?, u64::from(event.timestamp().0))))
            .collect();
        if clear.is_empty() {
            return;
        }
        if self.encrypted_since.is_none() {
            self.encrypted_since = trust::encrypted_since(&self.room).await;
        }
        let places = match main.upgrade() {
            Some(main) => trust::places(main.items().await.iter().rev().filter_map(|item| {
                let event = item.as_event()?;
                Some((event.event_id()?, turns_on_encryption(event.content())))
            })),
            None => HashMap::new(),
        };
        for (id, sent_ms) in clear {
            let sent = places
                .get(id)
                .copied()
                .unwrap_or_else(|| trust::sent_by_time(sent_ms, self.encrypted_since));
            self.clear.insert(id.to_owned(), sent);
        }
    }

    /// Asks the SDK what it says about a mark by now. Returns whether the
    /// messages of `key` have to be drawn again.
    async fn ask_about(&mut self, key: &Key) -> bool {
        // Without an answer, the room key is gone, what was said before stands.
        match trust::refresh::ask(&self.room, key).await {
            Some(says) => self.marks.note(key, says),
            None => false,
        }
    }

    /// The keys whose messages get another mark, or none, now that something
    /// `changed`.
    pub(crate) async fn changed_marks(&mut self, changed: &Changed) -> Vec<Key> {
        let mut redraw = Vec::new();
        for key in self.marks.concerned(changed) {
            if self.ask_about(&key).await {
                redraw.push(key);
            }
        }
        redraw
    }

    /// `Set` diffs for the messages in `items` that get another mark, or none,
    /// now that something `changed`: the SDK does not update all their items.
    pub(crate) async fn refresh_marks(
        &mut self,
        items: &Vector<Arc<SdkItem>>,
        changed: &Changed,
    ) -> Vec<TimelineDiff> {
        let redraw = self.changed_marks(changed).await;
        if redraw.is_empty() {
            return Vec::new();
        }
        self.draw_again(items, |event| {
            self.mark_keys(event).any(|key| redraw.contains(&key))
        })
    }

    /// `Set` diffs for the replies in `items` to the message `id`, which was
    /// loaded for them.
    pub(crate) async fn show_original(
        &mut self,
        items: &Vector<Arc<SdkItem>>,
        id: &EventId,
    ) -> Vec<TimelineDiff> {
        let quotes = |event: &EventTimelineItem| {
            message_actions::missing_original(event).is_some_and(|quoted| quoted == id)
        };
        let replies: Vec<_> = items
            .iter()
            .filter(|item| item.as_event().is_some_and(quotes))
            .cloned()
            .collect();
        self.warm_up(&replies).await;
        self.draw_again(items, quotes)
    }

    fn draw_again(
        &self,
        items: &Vector<Arc<SdkItem>>,
        concerned: impl Fn(&EventTimelineItem) -> bool,
    ) -> Vec<TimelineDiff> {
        items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.as_event().is_some_and(&concerned))
            .map(|(index, item)| TimelineDiff::Set {
                index,
                item: self.map_item(item),
            })
            .collect()
    }

    /// Checks an ended poll's end against the room: only the earliest end
    /// from the poll's sender or from someone who may redact others counts.
    /// Without the end the SDK took among the poll's relations (not loaded),
    /// the SDK's view stands and is checked again on the next update.
    async fn check_poll(&mut self, poll_id: &EventId, poll_sender: &UserId, poll: &PollState) {
        let results = poll.results();
        let Some(sdk_end) = results.end_time.map(|ts| u64::from(ts.0)) else {
            self.polls.remove(poll_id);
            return;
        };
        if matches!(self.polls.get(poll_id), Some((end, None)) if *end == sdk_end) {
            return;
        }
        let Some((ends, votes)) = poll_relations(&self.room, poll_id).await else {
            return;
        };
        if !ends.iter().any(|end| end.timestamp_ms == sdk_end) {
            self.polls.remove(poll_id);
            return;
        }
        let levels = self.room.power_levels().await.ok();
        let may_redact_others = |user: &str| {
            let (Some(levels), Ok(user)) = (&levels, UserId::parse(user)) else {
                return false;
            };
            levels.user_can_redact_event_of_other(&user)
        };
        let end = crate::polls::effective_end(poll_sender.as_str(), &ends, may_redact_others);
        let recounted = (end != Some(sdk_end))
            .then(|| crate::polls::PollContent::from_result(results).recount(&votes, end));
        self.polls.insert(poll_id.to_owned(), (sdk_end, recounted));
    }

    /// A stable poll counted from the votes and ends the event cache holds;
    /// only an end from someone allowed to end it counts.
    async fn count_stable_poll(
        &self,
        poll_id: &EventId,
        poll_sender: &UserId,
        poll: crate::polls::PollContent,
    ) -> crate::polls::PollContent {
        let Some((ends, votes)) = poll_relations(&self.room, poll_id).await else {
            return poll;
        };
        let levels = self.room.power_levels().await.ok();
        let may_redact_others = |user: &str| {
            let (Some(levels), Ok(user)) = (&levels, UserId::parse(user)) else {
                return false;
            };
            levels.user_can_redact_event_of_other(&user)
        };
        let end = crate::polls::effective_end(poll_sender.as_str(), &ends, may_redact_others);
        poll.recount(&votes, end)
    }

    /// Counts a known stable poll again after a vote or end for it arrived,
    /// and marks its item to be drawn again if the count changed.
    async fn recount_stable_poll(&mut self, poll_id: &EventId) {
        let Some((sender, poll, known)) = self.stable_polls.get(poll_id).cloned() else {
            return;
        };
        let counted = self.count_stable_poll(poll_id, &sender, poll.clone()).await;
        if counted != known {
            self.stable_polls
                .insert(poll_id.to_owned(), (sender, poll, counted));
            if !self.changed_polls.iter().any(|id| id == poll_id) {
                self.changed_polls.push(poll_id.to_owned());
            }
        }
    }

    /// `Set` diffs for the stable polls in `items` whose count changed, as
    /// the SDK does not update their items when a vote or end arrives.
    /// `items` is the timeline after the diffs just mapped.
    pub(crate) fn refresh_stable_polls(
        &mut self,
        items: &Vector<Arc<SdkItem>>,
    ) -> Vec<TimelineDiff> {
        let changed = std::mem::take(&mut self.changed_polls);
        if changed.is_empty() {
            return Vec::new();
        }
        items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                item.as_event()
                    .and_then(EventTimelineItem::event_id)
                    .is_some_and(|id| changed.iter().any(|c| c == id))
            })
            .map(|(index, item)| TimelineDiff::Set {
                index,
                item: self.map_item(item),
            })
            .collect()
    }

    pub(crate) fn cached(&self, user_id: &UserId) -> UserRef {
        UserRef {
            id: user_id.to_string(),
            name: self
                .names
                .get(user_id)
                .cloned()
                .unwrap_or_else(|| fallback_name(user_id.as_str())),
            avatar_url: self.avatars.get(user_id).cloned(),
        }
    }

    pub(crate) fn seed_names(
        &mut self,
        names: &HashMap<OwnedUserId, String>,
        avatars: &HashMap<OwnedUserId, String>,
    ) {
        self.names
            .extend(names.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.avatars
            .extend(avatars.iter().map(|(k, v)| (k.clone(), v.clone())));
    }

    pub(crate) fn cached_names(
        &self,
    ) -> (&HashMap<OwnedUserId, String>, &HashMap<OwnedUserId, String>) {
        (&self.names, &self.avatars)
    }

    /// Whether a mapped [`TimelineItem`] for `item` depends only on `item`
    /// itself and the room's member names/avatars (no polls, missing quotes,
    /// trust marks or timeline-around clear-message dating), so it can be
    /// reused by `Arc::ptr_eq` across room switches while room state is unchanged.
    pub(crate) fn is_cacheable(&self, item: &SdkItem) -> bool {
        if self.main.is_some() {
            return false;
        }
        let Some(event) = item.as_event() else {
            return true;
        };
        poll_state(event).is_none()
            && stable_poll_start(event).is_none()
            && stable_poll_relation_target(event).is_none()
            && message_actions::missing_original(event).is_none()
            && self.mark_keys(event).next().is_none()
    }

    pub(crate) async fn map_items<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a Arc<SdkItem>> + Clone,
    ) -> Vec<TimelineItem> {
        self.warm_up(items.clone()).await;
        items.into_iter().map(|item| self.map_item(item)).collect()
    }

    /// Like [`Self::map_items`], reusing previously mapped items when the exact
    /// same `Arc<SdkItem>` pointer is still in the SDK timeline and the item is
    /// [`Self::is_cacheable`].
    pub(crate) async fn map_items_cached<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a Arc<SdkItem>>,
        previous: &[(Arc<SdkItem>, TimelineItem)],
    ) -> Vec<TimelineItem> {
        let items: Vec<&Arc<SdkItem>> = items.into_iter().collect();
        if previous.is_empty() {
            return self.map_items(items).await;
        }
        let by_ptr: HashMap<usize, &TimelineItem> = previous
            .iter()
            .map(|(sdk, mapped)| (Arc::as_ptr(sdk) as usize, mapped))
            .collect();
        let mut misses: Vec<&Arc<SdkItem>> = Vec::new();
        let mut slots: Vec<Option<TimelineItem>> = Vec::with_capacity(items.len());
        for &item in &items {
            if self.is_cacheable(item)
                && let Some(mapped) = by_ptr.get(&(Arc::as_ptr(item) as usize))
            {
                slots.push(Some((*mapped).clone()));
            } else {
                misses.push(item);
                slots.push(None);
            }
        }
        if !misses.is_empty() {
            self.warm_up(misses.iter().copied()).await;
        }
        items
            .into_iter()
            .zip(slots)
            .map(|(item, cached)| cached.unwrap_or_else(|| self.map_item(item)))
            .collect()
    }

    pub(crate) async fn map_diffs(
        &mut self,
        diffs: Vec<VectorDiff<Arc<SdkItem>>>,
    ) -> Vec<TimelineDiff> {
        let diffs = last_sets(diffs);
        // Batch-prefetch all missing member profiles across the entire diff
        // batch in a single store read instead of once per diff entry.
        let mut wanted = Vec::new();
        for diff in &diffs {
            match diff {
                VectorDiff::Append { values } | VectorDiff::Reset { values } => {
                    self.collect_missing_users(values.iter(), &mut wanted);
                }
                VectorDiff::PushFront { value }
                | VectorDiff::PushBack { value }
                | VectorDiff::Insert { value, .. }
                | VectorDiff::Set { value, .. } => {
                    self.collect_missing_users([value], &mut wanted);
                }
                VectorDiff::Clear
                | VectorDiff::PopFront
                | VectorDiff::PopBack
                | VectorDiff::Remove { .. }
                | VectorDiff::Truncate { .. } => {}
            }
        }
        if !wanted.is_empty() {
            self.prefetch(&wanted).await;
        }

        let mut out = Vec::with_capacity(diffs.len());
        for diff in diffs {
            let mapped = match diff {
                VectorDiff::Append { values } => {
                    TimelineDiff::Append(self.map_items(values.iter()).await)
                }
                VectorDiff::Clear => TimelineDiff::Clear,
                VectorDiff::PushFront { value } => {
                    TimelineDiff::PushFront(self.map_one(&value).await)
                }
                VectorDiff::PushBack { value } => {
                    TimelineDiff::PushBack(self.map_one(&value).await)
                }
                VectorDiff::PopFront => TimelineDiff::PopFront,
                VectorDiff::PopBack => TimelineDiff::PopBack,
                VectorDiff::Insert { index, value } => TimelineDiff::Insert {
                    index,
                    item: self.map_one(&value).await,
                },
                VectorDiff::Set { index, value } => TimelineDiff::Set {
                    index,
                    item: self.map_one(&value).await,
                },
                VectorDiff::Remove { index } => TimelineDiff::Remove { index },
                VectorDiff::Truncate { length } => TimelineDiff::Truncate { length },
                VectorDiff::Reset { values } => {
                    TimelineDiff::Reset(self.map_items(values.iter()).await)
                }
            };
            out.push(mapped);
        }
        out
    }

    async fn map_one(&mut self, item: &Arc<SdkItem>) -> TimelineItem {
        self.warm_up([item]).await;
        self.map_item(item)
    }

    fn map_item(&self, item: &SdkItem) -> TimelineItem {
        let kind = if let Some(event) = item.as_event() {
            ItemKind::Event(self.map_event(event))
        } else {
            match item.as_virtual() {
                Some(VirtualTimelineItem::DateDivider(ts)) => ItemKind::DateDivider {
                    timestamp_ms: u64::from(ts.0),
                },
                Some(VirtualTimelineItem::ReadMarker) => ItemKind::ReadMarker,
                Some(VirtualTimelineItem::TimelineStart) | None => ItemKind::TimelineStart,
            }
        };
        TimelineItem {
            id: item.unique_id().0.clone(),
            kind,
        }
    }

    /// The warning for a message the SDK has `warning` for.
    fn warning_by_now(
        &self,
        event: &EventTimelineItem,
        warning: TrustWarning,
    ) -> Option<TrustWarning> {
        if warning.reason == TrustReason::SentInClear && self.main.is_some() {
            let sent = event.event_id().and_then(|id| self.clear.get(id));
            return trust::clear_warning(sent.copied().unwrap_or(trust::Sent::Unknown));
        }
        match mark_key(event) {
            Some(key) => self.marks.warning(&key),
            None => Some(warning),
        }
    }

    fn map_event(&self, event: &EventTimelineItem) -> EventItem {
        let sender_id = event.sender();
        let (sender_name, sender_avatar) = match event.sender_profile() {
            TimelineDetails::Ready(profile) => (
                crate::visible_text::clean_name(profile.display_name.as_deref()),
                profile.avatar_url.as_ref().map(ToString::to_string),
            ),
            _ => (None, None),
        };
        let sender_name = sender_name.unwrap_or_else(|| self.cached(sender_id).name);

        let mut receipts: Vec<_> = event
            .read_receipts()
            .iter()
            .filter(|(user, _)| **user != self.own_user_id)
            .map(|(user, receipt)| (receipt.ts.map(|ts| u64::from(ts.0)), self.cached(user)))
            .collect();
        order_receipts(&mut receipts);

        let call_membership = call_membership_of(event);
        let mut content = match call_membership {
            Some(joined) => EventContent::State(state_text::call_membership(&sender_name, joined)),
            None => map_content(event.content(), &sender_name),
        };
        if let EventContent::Redacted { reason } = &mut content {
            *reason = non_blank(event.redaction_reason());
        }
        if let (EventContent::Poll(poll), Some(event_id)) = (&mut content, event.event_id())
            && let Some((_, Some(checked))) = self.polls.get(event_id)
        {
            **poll = checked.clone();
        }
        let stable_poll = stable_poll_start(event).map(|start| {
            event
                .event_id()
                .and_then(|id| self.stable_polls.get(id))
                .map_or(start, |(_, _, counted)| counted.clone())
        });
        if let Some(poll) = &stable_poll {
            content = EventContent::Poll(Box::new(poll.clone()));
        }
        let broken = crate::broken_message::read(event);
        if let Some(broken) = &broken {
            content = broken.content.clone();
        }
        if let EventContent::Media(media) = &mut content {
            media.spoiler = match event.original_json() {
                Some(raw) => raw
                    .get_field::<serde_json::Value>("content")
                    .ok()
                    .flatten()
                    .and_then(|content| crate::media_message::spoiler_of(&content)),
                None => event
                    .transaction_id()
                    .is_some_and(|txn| crate::media_message::is_spoiler_echo(txn.as_str()))
                    .then(Default::default),
            };
        }
        let (card, card_action) = match &content {
            EventContent::Message { .. } => event
                .latest_json()
                .and_then(|raw| latest_content(raw.json().get()))
                .map_or((None, false), |content| message_extras(&content)),
            _ => (None, false),
        };
        if let Some(EventSendState::NotSentYet {
            progress: Some(progress),
        }) = event.send_state()
        {
            crate::media_message::set_upload_progress(
                &mut content,
                progress.progress.current,
                progress.progress.total,
            );
        }

        let is_state = call_membership.is_some() || is_state_content(event.content());
        let trust = trust::warning(event.get_shield(false), is_state, &content)
            .and_then(|warning| self.warning_by_now(event, warning));
        let mut relations = message_actions::map_relations(
            event,
            &self.own_user_id,
            &|user| self.cached(user).name,
            &|user| self.cached(user).avatar_url,
        );
        if let (Some(reply), Some(quote)) = (&mut relations.in_reply_to, self.quote_of(event)) {
            reply.state = quote;
        }
        // The SDK does not look at the relation of a message it cannot read.
        if let Some(root) = broken
            .as_ref()
            .and_then(|broken| broken.thread_root.clone())
        {
            relations.thread_root = Some(root);
        }
        if relations.in_reply_to.is_none() && relations.thread_root.is_none() {
            relations.in_reply_to = self.private_quote_of(event, &mut content);
        }

        EventItem {
            event_id: event.event_id().map(ToString::to_string),
            transaction_id: event.transaction_id().map(ToString::to_string),
            sender: UserRef {
                id: sender_id.to_string(),
                name: sender_name.clone(),
                avatar_url: sender_avatar,
            },
            timestamp_ms: u64::from(event.timestamp().0),
            is_own: event.is_own(),
            send_state: event
                .send_state()
                .map_or(SendState::Sent, |state| map_send_state(state, &content)),
            read_receipts: receipts.into_iter().map(|(_, user)| user).collect(),
            content,
            is_state,
            category: if call_membership.is_some() {
                EventCategory::Call
            } else if stable_poll.is_some() || broken.is_some() {
                EventCategory::Message
            } else {
                category_of(event.content())
            },
            mentions_me: mentions_me(event.content(), &self.own_user_id),
            card: card.map(Arc::new),
            card_action,
            trust,
            turns_on_encryption: turns_on_encryption(event.content()),
            encrypted: sent_encrypted(event),
            relations,
        }
    }
}

/// The key to ask about a message with, if it has a mark that can change.
fn mark_key(event: &EventTimelineItem) -> Option<Key> {
    let came_with = trust::of_shield(event.get_shield(false)).filter(|w| w.marks_message())?;
    // As `get_shield` does: a live location is as good as its last update.
    let info = match event.content().as_live_location_state() {
        Some(live) => live.latest_location()?.encryption_info(),
        None => event.encryption_info(),
    }?;
    Some(Key {
        sender: event.sender().to_owned(),
        session: info.session_id()?.to_owned(),
        came_with,
    })
}

/// The poll an event shows, if it is one.
fn poll_state(event: &EventTimelineItem) -> Option<&PollState> {
    match event.content() {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Poll(poll) => Some(poll),
            _ => None,
        },
        _ => None,
    }
}

/// The poll of a stable `m.poll.start` event, which the SDK keeps as an
/// unknown message, without votes.
pub(crate) fn stable_poll_start(event: &EventTimelineItem) -> Option<crate::polls::PollContent> {
    other_message_json(event, crate::polls::STABLE_START)
        .and_then(|json| crate::polls::stable_start(json.get("content")?))
}

/// The poll a stable `m.poll.response` or `m.poll.end` item is for.
fn stable_poll_relation_target(event: &EventTimelineItem) -> Option<OwnedEventId> {
    let TimelineItemContent::MsgLike(msg) = event.content() else {
        return None;
    };
    if !matches!(&msg.kind, MsgLikeKind::Other(_)) {
        return None;
    }
    let json = event
        .original_json()?
        .deserialize_as_unchecked::<serde_json::Value>()
        .ok()?;
    EventId::parse(crate::polls::stable_relation_target(&json)?).ok()
}

/// The JSON of an event the SDK keeps as an unknown message of `event_type`.
fn other_message_json(event: &EventTimelineItem, event_type: &str) -> Option<serde_json::Value> {
    let TimelineItemContent::MsgLike(msg) = event.content() else {
        return None;
    };
    let MsgLikeKind::Other(other) = &msg.kind else {
        return None;
    };
    if other.event_type().to_string() != event_type {
        return None;
    }
    event
        .original_json()?
        .deserialize_as_unchecked::<serde_json::Value>()
        .ok()
}

/// The end events and votes of a poll that the room's event cache holds.
pub(crate) async fn poll_relations(
    room: &Room,
    poll_id: &EventId,
) -> Option<(Vec<crate::polls::PollEnd>, Vec<crate::polls::PollVote>)> {
    use crate::polls::{PollRelation, poll_relation};
    let client = room.client();
    let event_cache = client.event_cache()?;
    let (cache, _drop_handles) = event_cache.room(room.room_id()).await.ok()?;
    let related = cache
        .find_event_relations(poll_id, Some(vec![RelationType::Reference]))
        .await
        .ok()?;
    let (mut ends, mut votes) = (Vec::new(), Vec::new());
    for event in &related {
        let Ok(json) = event.raw().deserialize_as_unchecked::<serde_json::Value>() else {
            continue;
        };
        match poll_relation(&json) {
            Some(PollRelation::End(end)) => ends.push(end),
            Some(PollRelation::Vote(vote)) => votes.push(vote),
            None => {}
        }
    }
    Some((ends, votes))
}

/// Whether a message's `m.mentions` names the signed-in user or the whole room.
fn mentions_me(content: &TimelineItemContent, own_user_id: &UserId) -> bool {
    let TimelineItemContent::MsgLike(msg) = content else {
        return false;
    };
    let MsgLikeKind::Message(message) = &msg.kind else {
        return false;
    };
    message.mentions().is_some_and(|mentions| {
        names_user(
            mentions.user_ids.iter().map(|id| id.as_str()),
            mentions.room,
            own_user_id.as_str(),
        )
    })
}

/// Drops each `Set` that a later `Set` of the same row replaces before any other
/// change. A receipt event sends two `Set`s per reader, each with all receipts so
/// far, and only the last one of a row is seen. Other changes may shift the rows,
/// so nothing is dropped across them.
fn last_sets<T>(diffs: Vec<VectorDiff<T>>) -> Vec<VectorDiff<T>> {
    let mut later = HashSet::new();
    let mut kept: Vec<_> = diffs
        .into_iter()
        .rev()
        .filter(|diff| match diff {
            VectorDiff::Set { index, .. } => later.insert(*index),
            _ => {
                later.clear();
                true
            }
        })
        .collect();
    kept.reverse();
    kept
}

/// Whether mentions of `users` (and of the whole room if `room`) include `own`.
fn names_user<'a>(mut users: impl Iterator<Item = &'a str>, room: bool, own: &str) -> bool {
    room || users.any(|user| user == own)
}

/// Most recent receipt first; receipts without a timestamp go last. Ties keep
/// their order so the result is stable.
fn order_receipts(receipts: &mut [(Option<u64>, UserRef)]) {
    receipts.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
}

fn map_send_state(state: &EventSendState, content: &EventContent) -> SendState {
    match state {
        EventSendState::NotSentYet { .. } => SendState::Sending,
        EventSendState::SendingFailed {
            is_recoverable: true,
            ..
        } => SendState::Waiting,
        EventSendState::SendingFailed { error, .. } => {
            let file = match content {
                EventContent::Media(media) => Some((media.filename.as_str(), media.size)),
                _ => None,
            };
            let (error, verify) = crate::encryption::refused_send(&QueueWedgeError::from(&**error))
                .unwrap_or_else(|| {
                    let text = crate::media_message::send_failure_text(&error.to_string(), file);
                    (text, false)
                });
            SendState::Failed { error, verify }
        }
        EventSendState::Sent { .. } => SendState::Sent,
    }
}

/// The local part of a Matrix ID (`@alice:example.org` → `alice`).
pub(crate) fn fallback_name(user_id: &str) -> String {
    crate::inbox::localpart(user_id).to_owned()
}

fn is_state_content(content: &TimelineItemContent) -> bool {
    matches!(
        content,
        TimelineItemContent::MembershipChange(_)
            | TimelineItemContent::ProfileChange(_)
            | TimelineItemContent::OtherState(_)
            | TimelineItemContent::FailedToParseState { .. }
    )
}

/// Whether this is the event that turned encryption on, not a later change of
/// its settings.
fn turns_on_encryption(content: &TimelineItemContent) -> bool {
    matches!(
        content,
        TimelineItemContent::OtherState(state) if matches!(
            state.content(),
            AnyOtherStateEventContentChange::RoomEncryption(StateEventContentChange::Original {
                prev_content: None,
                ..
            })
        )
    )
}

/// Whether the message itself was sent encrypted. An edited one has the
/// encryption of its last edit, so that one does not tell.
fn sent_encrypted(event: &EventTimelineItem) -> bool {
    event.content().is_unable_to_decrypt()
        || (event.encryption_info().is_some() && event.latest_edit_json().is_none())
}

fn category_of(content: &TimelineItemContent) -> EventCategory {
    match content {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Other(_) | MsgLikeKind::LiveLocation(_) => EventCategory::Hidden,
            _ => EventCategory::Message,
        },
        TimelineItemContent::MembershipChange(_) => EventCategory::Membership,
        TimelineItemContent::ProfileChange(_) => EventCategory::Profile,
        TimelineItemContent::OtherState(state) => other_state_category(state.content()),
        TimelineItemContent::FailedToParseMessageLike { event_type, .. }
            if diddy_rtc::ring::is_notification(&event_type.to_string()) =>
        {
            EventCategory::Call
        }
        TimelineItemContent::FailedToParseMessageLike { .. }
        | TimelineItemContent::FailedToParseState { .. } => EventCategory::Hidden,
        TimelineItemContent::CallInvite | TimelineItemContent::RtcNotification { .. } => {
            EventCategory::Call
        }
    }
}

/// The room's name, topic and avatar have their own line in the previous
/// client; other state only shows with "Show Hidden Events".
fn other_state_category(content: &AnyOtherStateEventContentChange) -> EventCategory {
    use AnyOtherStateEventContentChange as C;
    match content {
        C::RoomName(_) | C::RoomTopic(_) | C::RoomAvatar(_) => EventCategory::RoomDetails,
        _ => EventCategory::Hidden,
    }
}

fn map_content(content: &TimelineItemContent, sender: &str) -> EventContent {
    match content {
        TimelineItemContent::MsgLike(msg) => match &msg.kind {
            MsgLikeKind::Message(message) => {
                map_message_type(message.msgtype(), message.is_edited())
            }
            MsgLikeKind::Sticker(sticker) => {
                let content = sticker.content();
                crate::media_message::map_sticker(
                    &content.body,
                    &content.info,
                    &content.source.clone().into(),
                )
            }
            MsgLikeKind::Poll(poll) => EventContent::Poll(Box::new(
                crate::polls::PollContent::from_result(poll.results()),
            )),
            MsgLikeKind::Redacted => EventContent::Redacted { reason: None },
            MsgLikeKind::UnableToDecrypt(message) => EventContent::UnableToDecrypt {
                why: undecryptable(message),
            },
            MsgLikeKind::Other(_) => EventContent::Unsupported,
            MsgLikeKind::LiveLocation(state) => state
                .latest_location()
                .map(|location| EventContent::Location {
                    geo_uri: location.geo_uri().to_owned(),
                    live: true,
                })
                .unwrap_or(EventContent::Unsupported),
        },
        TimelineItemContent::MembershipChange(change) => {
            let name = crate::visible_text::clean_name(change.display_name().as_deref())
                .unwrap_or_else(|| fallback_name(change.user_id().as_str()));
            EventContent::State(state_text::membership(change.change(), sender, &name))
        }
        TimelineItemContent::ProfileChange(change) => {
            let name = fallback_name(change.user_id().as_str());
            let old_name = change
                .displayname_change()
                .and_then(|c| c.old.clone())
                .unwrap_or(name);
            EventContent::State(state_text::profile_change(
                &old_name,
                change.displayname_change().map(|c| c.new.as_deref()),
                change.avatar_url_change().map(|c| c.new.is_some()),
            ))
        }
        TimelineItemContent::OtherState(state) => {
            EventContent::State(state_text::other_state(state.content(), sender))
        }
        TimelineItemContent::FailedToParseMessageLike { event_type, .. } => {
            let event_type = event_type.to_string();
            if diddy_rtc::ring::is_notification(&event_type) {
                // The SDK cannot parse the current invitation format (it lacks
                // `notification_type`), so it arrives here as a failure.
                EventContent::State(state_text::call_started(sender))
            } else {
                EventContent::Unsupported
            }
        }
        TimelineItemContent::FailedToParseState { .. } => EventContent::Unsupported,
        TimelineItemContent::CallInvite | TimelineItemContent::RtcNotification { .. } => {
            EventContent::State(state_text::call_started(sender))
        }
    }
}

fn undecryptable(message: &EncryptedMessage) -> Undecryptable {
    match message {
        EncryptedMessage::MegolmV1AesSha2 { cause, .. } => utd_why(cause),
        _ => Undecryptable::Failed,
    }
}

/// Keys that never come (a device we will not trust, history we cannot get)
/// are a plain failure; refusals for "Only verified devices" say why.
pub(crate) fn utd_why(cause: &UtdCause) -> Undecryptable {
    match cause {
        UtdCause::Unknown | UtdCause::SentBeforeWeJoined => Undecryptable::WaitingForKey,
        UtdCause::UnsignedDevice => Undecryptable::UnsignedDevice,
        UtdCause::UnknownDevice => Undecryptable::UnknownDevice,
        UtdCause::VerificationViolation => Undecryptable::VerificationViolation,
        _ => Undecryptable::Failed,
    }
}

/// A reason with text in it, trimmed; blank reasons count as none.
pub(crate) fn non_blank(reason: Option<&str>) -> Option<String> {
    reason
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_owned)
}

/// Slot the call opens in (`org.matrix.msc4143.rtc.slot`) and the membership
/// of each participant (`org.matrix.msc3401.call.member`, pre-2026 format).
/// Both are call plumbing, so the timeline drops them; a call shows up through
/// its invitation, and a membership only where it joins or leaves a call (see
/// [`shows_in_timeline`]).
const CALL_PLUMBING_EVENT_TYPES: [&str; 2] = [
    "org.matrix.msc4143.rtc.slot",
    "org.matrix.msc3401.call.member",
];

pub(crate) fn is_unknown_message_type(event: &AnySyncTimelineEvent) -> bool {
    let AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(message)) = event
    else {
        return false;
    };
    let Some(content) = message.as_original().map(|original| &original.content) else {
        return false;
    };
    !matches!(content.relates_to, Some(Relation::Replacement(_)))
        && matches!(content.msgtype, MessageType::_Custom(_))
}

/// Stable poll events (`m.poll.start`, `m.poll.response`, `m.poll.end`),
/// which the SDK's default filter drops: the start shows as a poll, the
/// votes and ends as hidden items that update its count.
pub(crate) fn is_stable_poll_event(event: &AnySyncTimelineEvent) -> bool {
    match event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::PollStart(start)) => {
            start.as_original().is_some_and(|start| {
                !matches!(start.content.relates_to, Some(Relation::Replacement(_)))
            })
        }
        AnySyncTimelineEvent::MessageLike(
            AnySyncMessageLikeEvent::PollResponse(_) | AnySyncMessageLikeEvent::PollEnd(_),
        ) => true,
        _ => false,
    }
}

/// Whether the timeline leaves this event out altogether.
pub(crate) fn is_call_plumbing_event(event_type: &str) -> bool {
    CALL_PLUMBING_EVENT_TYPES.contains(&event_type)
}

/// Whether the timeline shows this event at all (on top of the SDK's default
/// filter): call plumbing is dropped, except a membership that joins or leaves
/// a call, which reads "Ava joined the call" / "Ava ended the call".
pub(crate) fn shows_in_timeline(event: &AnySyncTimelineEvent) -> bool {
    match event {
        AnySyncTimelineEvent::State(AnySyncStateEvent::CallMember(member)) => {
            call_membership_change(member).is_some()
        }
        _ => !is_call_plumbing_event(&event.event_type().to_string()),
    }
}

/// `Some(true)` if this membership puts its sender in a call, `Some(false)` if
/// it takes them out, `None` if it changes neither (or was deleted).
fn call_membership_change(member: &SyncStateEvent<CallMemberEventContent>) -> Option<bool> {
    let member = member.as_original()?;
    let in_call = |content: &CallMemberEventContent| !content.memberships().is_empty();
    state_text::call_membership_row(
        in_call(&member.content),
        member.unsigned.prev_content.as_ref().map(in_call),
    )
}

/// The SDK keeps no content for call memberships, so this reads it from the
/// event itself: `Some(joined)` for a membership the timeline shows.
fn call_membership_of(event: &EventTimelineItem) -> Option<bool> {
    let TimelineItemContent::OtherState(state) = event.content() else {
        return None;
    };
    if state.content().event_type() != StateEventType::CallMember {
        return None;
    }
    match event.original_json()?.deserialize().ok()? {
        AnySyncTimelineEvent::State(AnySyncStateEvent::CallMember(member)) => {
            call_membership_change(&member)
        }
        _ => None,
    }
}

/// Text, notices and emotes keep their text, media becomes
/// [`EventContent::Media`]; everything else a one-line placeholder.
pub(crate) fn map_message_type(msgtype: &MessageType, edited: bool) -> EventContent {
    let message = |style, body: &str, formatted: Option<&_>| EventContent::Message {
        style,
        body: body.to_owned(),
        formatted_html: formatted_html(formatted),
        edited,
    };
    if let Some(media) = crate::media_message::map_media_message(msgtype) {
        return media;
    }
    match msgtype {
        MessageType::Text(text) => message(MessageStyle::Text, &text.body, text.formatted.as_ref()),
        MessageType::Notice(text) => {
            message(MessageStyle::Notice, &text.body, text.formatted.as_ref())
        }
        MessageType::Emote(text) => {
            message(MessageStyle::Emote, &text.body, text.formatted.as_ref())
        }
        MessageType::ServerNotice(notice) => message(MessageStyle::Notice, &notice.body, None),
        MessageType::Location(c) => EventContent::Location {
            geo_uri: c.geo_uri.clone(),
            live: false,
        },
        // Of a kind nobody here knows: its text is there for this.
        MessageType::_Custom(_) if !msgtype.body().trim().is_empty() => {
            message(MessageStyle::Text, msgtype.body(), None)
        }
        _ => EventContent::Unsupported,
    }
}

fn formatted_html(
    formatted: Option<&matrix_sdk::ruma::events::room::message::FormattedBody>,
) -> Option<String> {
    formatted
        .filter(|f| f.format == MessageFormat::Html)
        .map(|f| f.body.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::room::message::{
        ImageMessageEventContent, RoomMessageEventContent,
    };
    use matrix_sdk::ruma::owned_mxc_uri;

    /// Both lists leave a timeline of the items `0..len` the same.
    fn assert_same_result(len: u32, diffs: &[VectorDiff<u32>]) {
        let apply = |diffs: &[VectorDiff<u32>]| {
            let mut items: Vector<u32> = (0..len).collect();
            for diff in diffs {
                diff.clone().apply(&mut items);
            }
            items
        };
        assert_eq!(apply(&last_sets(diffs.to_vec())), apply(diffs));
    }

    fn set(index: usize, value: u32) -> VectorDiff<u32> {
        VectorDiff::Set { index, value }
    }

    #[test]
    fn a_burst_of_receipts_sets_each_row_once() {
        // Every reader leaves the one message and arrives at the other.
        let diffs: Vec<_> = (10..20).flat_map(|v| [set(0, v), set(2, v + 10)]).collect();
        assert_eq!(last_sets(diffs.clone()), [set(0, 19), set(2, 29)]);
        assert_same_result(3, &diffs);
    }

    #[test]
    fn sets_are_not_dropped_across_other_changes() {
        let others = [
            VectorDiff::Append {
                values: [90, 91].into_iter().collect(),
            },
            VectorDiff::Clear,
            VectorDiff::PushFront { value: 92 },
            VectorDiff::PushBack { value: 93 },
            VectorDiff::PopFront,
            VectorDiff::PopBack,
            VectorDiff::Insert {
                index: 1,
                value: 94,
            },
            VectorDiff::Remove { index: 0 },
            VectorDiff::Truncate { length: 3 },
            VectorDiff::Reset {
                values: (50..55).collect(),
            },
        ];
        for other in others {
            // Row 1 is there after every one of them, except `Clear`.
            let mut diffs = vec![set(1, 10), set(1, 11), other.clone()];
            if other != VectorDiff::Clear {
                diffs.extend([set(1, 12), set(1, 13)]);
                assert_eq!(last_sets(diffs.clone()), [set(1, 11), other, set(1, 13)]);
            }
            assert_same_result(4, &diffs);
        }
    }

    #[test]
    fn dropping_replaced_sets_never_changes_the_result() {
        // Every list of four changes from these, on a timeline of three.
        let changes = [
            set(0, 10),
            set(0, 11),
            set(1, 12),
            VectorDiff::PushFront { value: 13 },
            VectorDiff::PushBack { value: 14 },
            VectorDiff::Insert {
                index: 1,
                value: 15,
            },
        ];
        let count = changes.len();
        for number in 0..count.pow(4) {
            let diffs: Vec<_> = (0..4)
                .map(|place| changes[number / count.pow(place) % count].clone())
                .collect();
            assert_same_result(3, &diffs);
        }
    }

    #[test]
    fn a_message_that_is_tried_again_waits_and_has_not_failed() {
        let failed = |is_recoverable| EventSendState::SendingFailed {
            error: Arc::new(matrix_sdk::Error::ConcurrentRequestFailed),
            is_recoverable,
        };
        let text = EventContent::Unsupported;
        assert_eq!(map_send_state(&failed(true), &text), SendState::Waiting);
        assert!(matches!(
            map_send_state(&failed(false), &text),
            SendState::Failed { verify: false, .. }
        ));
    }

    #[test]
    fn distinct_users_keep_the_first_of_each() {
        let ids: Vec<OwnedUserId> = ["@b:x.org", "@a:x.org", "@b:x.org", "@c:x.org", "@a:x.org"]
            .into_iter()
            .map(|id| UserId::parse(id).unwrap())
            .collect();
        let distinct = distinct_users(ids.iter().map(|id| &**id));
        let distinct: Vec<&str> = distinct.iter().map(|id| id.as_str()).collect();
        assert_eq!(distinct, ["@b:x.org", "@a:x.org", "@c:x.org"]);
        assert!(distinct_users([]).is_empty());
    }

    #[test]
    fn only_uncached_users_are_looked_up_once_each() {
        let ann = matrix_sdk::ruma::owned_user_id!("@ann:example.org");
        let bob = matrix_sdk::ruma::owned_user_id!("@bob:example.org");
        let cat = matrix_sdk::ruma::owned_user_id!("@cat:example.org");
        let cached = HashMap::from([(ann.clone(), "Ann".to_owned())]);
        let wanted = [bob.clone(), ann, cat.clone(), bob.clone()];
        assert_eq!(missing_users(&cached, &wanted), [bob, cat]);
        assert!(missing_users(&cached, &[]).is_empty());
    }

    fn message_type(content: RoomMessageEventContent) -> MessageType {
        content.msgtype
    }

    #[test]
    fn mentions_name_the_user_or_the_room() {
        let me = "@me:example.org";
        assert!(names_user(["@a:x", me].into_iter(), false, me));
        assert!(names_user(std::iter::empty(), true, me));
        assert!(!names_user(["@a:x"].into_iter(), false, me));
        assert!(!names_user(std::iter::empty(), false, me));
    }

    #[test]
    fn plain_text_maps_to_message() {
        let msgtype = message_type(RoomMessageEventContent::text_plain("hello"));
        assert_eq!(
            map_message_type(&msgtype, false),
            EventContent::Message {
                style: MessageStyle::Text,
                body: "hello".into(),
                formatted_html: None,
                edited: false,
            }
        );
    }

    #[test]
    fn markdown_keeps_html_and_edit_flag() {
        let msgtype = message_type(RoomMessageEventContent::text_markdown("**bold**"));
        let EventContent::Message {
            body,
            formatted_html,
            edited,
            ..
        } = map_message_type(&msgtype, true)
        else {
            panic!("expected a message");
        };
        assert_eq!(body, "**bold**");
        assert!(formatted_html.is_some_and(|html| html.contains("<strong>bold</strong>")));
        assert!(edited);
    }

    #[test]
    fn notice_and_emote_keep_their_style() {
        let notice = message_type(RoomMessageEventContent::notice_plain("beep"));
        let emote = message_type(RoomMessageEventContent::emote_plain("waves"));
        assert!(matches!(
            map_message_type(&notice, false),
            EventContent::Message {
                style: MessageStyle::Notice,
                ..
            }
        ));
        assert!(matches!(
            map_message_type(&emote, false),
            EventContent::Message {
                style: MessageStyle::Emote,
                ..
            }
        ));
    }

    #[test]
    fn images_map_to_media() {
        let image = MessageType::Image(ImageMessageEventContent::plain(
            "cat.png".into(),
            owned_mxc_uri!("mxc://example.org/abc"),
        ));
        let EventContent::Media(media) = map_message_type(&image, false) else {
            panic!("expected media");
        };
        assert_eq!(media.filename, "cat.png");
        assert_eq!(media.kind, crate::media_message::MediaKind::Image);
    }

    fn sync_event(json: serde_json::Value) -> AnySyncTimelineEvent {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn unknown_message_types_are_let_through_but_not_their_edits() {
        let message = |content: serde_json::Value| {
            sync_event(serde_json::json!({
                "type": "m.room.message",
                "event_id": "$a",
                "sender": "@a:example.org",
                "origin_server_ts": 1,
                "content": content,
            }))
        };
        assert!(is_unknown_message_type(&message(
            serde_json::json!({"msgtype": "org.example.custom", "body": "x"})
        )));
        assert!(!is_unknown_message_type(&message(
            serde_json::json!({"msgtype": "m.text", "body": "x"})
        )));
        assert!(!is_unknown_message_type(&message(serde_json::json!({
            "msgtype": "org.example.custom",
            "body": "* x",
            "m.new_content": {"msgtype": "org.example.custom", "body": "x"},
            "m.relates_to": {"rel_type": "m.replace", "event_id": "$b"},
        }))));
    }

    #[test]
    fn the_filter_follows_the_previous_clients_settings() {
        let event = |category, content| EventItem {
            event_id: None,
            transaction_id: None,
            sender: UserRef {
                id: "@a:x".into(),
                name: "a".into(),
                avatar_url: None,
            },
            timestamp_ms: 0,
            is_own: false,
            send_state: SendState::Sent,
            read_receipts: Vec::new(),
            content,
            category,
            is_state: false,
            mentions_me: false,
            card: None,
            card_action: false,
            trust: None,
            turns_on_encryption: false,
            encrypted: false,
            relations: Default::default(),
        };
        let state = |category| event(category, EventContent::State(state_text::call_started("x")));
        let defaults = TimelineFilter::from_settings(&crate::settings::Settings::default());
        assert!(defaults.shows(&state(EventCategory::Membership)));
        assert!(!defaults.shows(&state(EventCategory::Profile)));
        assert!(defaults.shows(&state(EventCategory::RoomDetails)));
        assert!(defaults.shows(&state(EventCategory::Call)));
        assert!(!defaults.shows(&state(EventCategory::Hidden)));
        assert!(!defaults.shows(&event(
            EventCategory::Message,
            EventContent::Redacted { reason: None }
        )));
        assert!(defaults.shows(&event(
            EventCategory::Message,
            EventContent::UnableToDecrypt {
                why: Undecryptable::Failed
            }
        )));

        let all = TimelineFilter::SHOW_ALL;
        assert!(all.shows(&state(EventCategory::Hidden)));
        assert!(all.shows(&event(
            EventCategory::Message,
            EventContent::Redacted { reason: None }
        )));
        // The commands of bot card buttons are never drawn.
        let command = EventItem {
            card_action: true,
            ..event(
                EventCategory::Message,
                EventContent::State(state_text::call_started("x")),
            )
        };
        assert!(!all.shows(&command));
        let no_members = TimelineFilter {
            hide_membership: true,
            ..all
        };
        assert!(!no_members.shows(&state(EventCategory::Membership)));
        assert!(no_members.shows(&state(EventCategory::Profile)));
    }

    #[test]
    fn retention_takes_old_messages_and_never_state_events() {
        let message = EventItem {
            event_id: Some("$a".into()),
            transaction_id: None,
            sender: UserRef {
                id: "@a:x".into(),
                name: "a".into(),
                avatar_url: None,
            },
            timestamp_ms: 1_000,
            is_own: false,
            send_state: SendState::Sent,
            read_receipts: Vec::new(),
            content: EventContent::Unsupported,
            category: EventCategory::Message,
            is_state: false,
            mentions_me: false,
            card: None,
            card_action: false,
            trust: None,
            turns_on_encryption: false,
            encrypted: false,
            relations: Default::default(),
        };
        let filter = TimelineFilter {
            expired_before_ms: Some(2_000),
            ..TimelineFilter::SHOW_ALL
        };
        assert!(!filter.shows(&message));
        assert!(TimelineFilter::SHOW_ALL.shows(&message));
        let kept = [
            EventItem {
                is_state: true,
                ..message.clone()
            },
            EventItem {
                event_id: None,
                ..message.clone()
            },
            EventItem {
                timestamp_ms: 2_000,
                ..message
            },
        ];
        for event in kept {
            assert!(filter.shows(&event), "{event:?}");
        }
    }

    #[test]
    fn call_plumbing_is_hidden_and_conversation_is_not() {
        assert!(is_call_plumbing_event("org.matrix.msc4143.rtc.slot"));
        assert!(is_call_plumbing_event("org.matrix.msc3401.call.member"));
        assert!(!is_call_plumbing_event("m.room.member"));
        assert!(!is_call_plumbing_event("m.room.name"));
        assert!(!is_call_plumbing_event(
            "org.matrix.msc4075.rtc.notification"
        ));
        assert!(!is_call_plumbing_event("m.rtc.member"));
    }

    #[test]
    fn a_message_of_an_unknown_kind_shows_its_text() {
        let shown = |body: &str| {
            let msgtype = MessageType::new("org.example.wave", body.into(), Default::default());
            map_message_type(&msgtype.unwrap(), false)
        };
        assert!(matches!(shown("waves"), EventContent::Message { body, .. } if body == "waves"));
        assert_eq!(shown(" "), EventContent::Unsupported);
    }

    fn failed_to_parse(event_type: &str) -> TimelineItemContent {
        TimelineItemContent::FailedToParseMessageLike {
            event_type: event_type.into(),
            error: Arc::new(serde_json::from_str::<u8>("\"x\"").unwrap_err()),
        }
    }

    #[test]
    fn current_format_call_invite_reads_as_a_call_start() {
        // matrix-sdk cannot parse `m.rtc.invite` (no `notification_type`), so
        // it reaches the timeline as a failed event under the MSC4075 type.
        assert_eq!(
            map_content(
                &failed_to_parse("org.matrix.msc4075.rtc.notification"),
                "Alice"
            ),
            EventContent::State(state_text::call_started("Alice"))
        );
        assert_eq!(
            map_content(&failed_to_parse("m.rtc.notification"), "Alice"),
            EventContent::State(state_text::call_started("Alice"))
        );
    }

    #[test]
    fn other_unparsable_events_stay_unsupported() {
        assert_eq!(
            map_content(&failed_to_parse("org.example.thing"), "Alice"),
            EventContent::Unsupported
        );
    }

    #[test]
    fn keys_that_may_still_arrive_are_waited_for() {
        use Undecryptable as U;
        for (cause, why) in [
            (UtdCause::Unknown, U::WaitingForKey),
            (UtdCause::SentBeforeWeJoined, U::WaitingForKey),
            (UtdCause::Malformed, U::Failed),
            (UtdCause::UnsignedDevice, U::UnsignedDevice),
            (UtdCause::UnknownDevice, U::UnknownDevice),
            (UtdCause::VerificationViolation, U::VerificationViolation),
        ] {
            assert_eq!(utd_why(&cause), why, "{cause:?}");
        }
    }

    #[test]
    fn blank_redaction_reasons_count_as_none() {
        assert_eq!(non_blank(Some("  spam ")), Some("spam".to_owned()));
        assert_eq!(non_blank(Some("   ")), None);
        assert_eq!(non_blank(None), None);
    }

    #[test]
    fn legacy_call_invite_reads_as_a_call_start() {
        assert_eq!(
            map_content(&TimelineItemContent::CallInvite, "Bob"),
            EventContent::State(state_text::call_started("Bob"))
        );
    }

    #[test]
    fn fallback_name_is_the_local_part() {
        assert_eq!(fallback_name("@alice:example.org"), "alice");
        assert_eq!(fallback_name("alice"), "alice");
    }

    #[test]
    fn receipts_are_most_recent_first() {
        let user = |name: &str| UserRef {
            id: format!("@{name}:example.org"),
            name: name.into(),
            avatar_url: None,
        };
        let mut receipts = vec![
            (None, user("none")),
            (Some(1), user("old")),
            (Some(9), user("new")),
        ];
        order_receipts(&mut receipts);
        let names: Vec<_> = receipts.iter().map(|(_, u)| u.name.as_str()).collect();
        assert_eq!(names, ["new", "old", "none"]);
    }

    #[test]
    fn cards_come_from_the_latest_content() {
        let event = |content: serde_json::Value| {
            serde_json::json!({"type": "m.room.message", "content": content}).to_string()
        };
        let note = serde_json::json!({"v": 1, "kind": "note", "text": "Queue is full"});
        // A plain message is not even parsed.
        assert_eq!(
            latest_content(&event(
                serde_json::json!({"msgtype": "m.text", "body": "hi"})
            )),
            None
        );
        let content = latest_content(&event(serde_json::json!({
            "msgtype": "m.notice", "body": "x", "dev.diddy.card": note
        })))
        .expect("content");
        assert!(matches!(
            message_extras(&content),
            (Some(MessageCard::Bot(_)), false)
        ));
        // An edit carries the new card in `m.new_content`.
        let edit = latest_content(&event(serde_json::json!({
            "msgtype": "m.notice",
            "body": "* x",
            "m.new_content": {"msgtype": "m.notice", "body": "y", "dev.diddy.card": note},
        })))
        .expect("content");
        assert_eq!(edit["body"], "y");
        // Emotes never become cards.
        let emote = serde_json::json!({"msgtype": "m.emote", "body": "x", "dev.diddy.card": note});
        assert_eq!(message_extras(&emote), (None, false));
        let music = serde_json::json!({"msgtype": "m.text", "body": "x", "app.diddy.music": {
            "v": 1, "title": "S", "url": "https://open.spotify.com/track/1"
        }});
        assert!(matches!(
            message_extras(&music),
            (Some(MessageCard::Music(_)), false)
        ));
        let action = crate::bot_card::card_action_content("!skip");
        assert_eq!(message_extras(&action), (None, true));
    }
}
