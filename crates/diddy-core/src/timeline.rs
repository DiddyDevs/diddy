//! Plain-data view of a room timeline.
//!
//! The UI never sees `matrix_sdk_ui::timeline` types. This module defines the
//! DTOs it receives and converts the SDK's items and `VectorDiff`s into them.
//! The conversion is split into small pure functions so the wording and the
//! mapping rules can be unit-tested without a homeserver.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::incoming_call::is_notification_event;
use crate::message_actions::{self, MessageRelations};
use matrix_sdk::Room;
use matrix_sdk::ruma::events::StateEventContentChange;
use matrix_sdk::ruma::events::room::message::{MessageFormat, MessageType};
use matrix_sdk::ruma::{OwnedEventId, OwnedUserId, UserId};
use matrix_sdk_ui::eyeball_im::VectorDiff;
use matrix_sdk_ui::timeline::{
    AnyOtherStateEventContentChange, EventSendState, EventTimelineItem, MembershipChange,
    MsgLikeKind, TimelineDetails, TimelineItem as SdkItem, TimelineItemContent,
    VirtualTimelineItem,
};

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
    /// Message types we cannot show yet (locations, …) as one line.
    Placeholder(String),
    Redacted,
    /// Keys are missing; the SDK retries when they arrive.
    UnableToDecrypt,
    /// Membership and other state changes as one line, e.g. "Alice joined the room".
    State(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendState {
    /// Remote events and local echoes the server has acknowledged.
    Sent,
    /// A local echo that is queued or in flight.
    Sending,
    Failed {
        error: String,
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
    /// A call starting.
    Call,
    /// Everything the previous client draws only with "Show Hidden Events":
    /// other state (permissions, join rules, …) and unknown event types.
    Hidden,
}

/// The settings that decide which timeline items are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimelineFilter {
    pub hide_membership: bool,
    pub hide_profile: bool,
    pub show_hidden: bool,
}

impl TimelineFilter {
    /// Draws every event, for views the settings do not apply to.
    pub const SHOW_ALL: Self = Self {
        hide_membership: false,
        hide_profile: false,
        show_hidden: true,
    };

    pub fn from_settings(settings: &crate::settings::Settings) -> Self {
        Self {
            hide_membership: settings.hide_membership_events,
            hide_profile: settings.hide_profile_events,
            show_hidden: settings.show_hidden_events,
        }
    }

    /// Whether `event` is drawn, like the previous client: deleted messages
    /// and events without a renderer only with "Show Hidden Events".
    pub fn shows(&self, event: &EventItem) -> bool {
        if matches!(event.content, EventContent::Redacted) {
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
    /// The message mentions the signed-in user or the whole room (`m.mentions`).
    pub mentions_me: bool,
    /// Reactions, the quoted message and thread information.
    pub relations: MessageRelations,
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
    /// All items; sent right after a room is opened.
    Snapshot(Vec<TimelineItem>),
    /// Changes in the order they must be applied.
    Diffs(Vec<TimelineDiff>),
}

/// Resolves display names for users, caching them for the open timeline.
///
/// The SDK hands out names for message senders but not for read receipts, and
/// asking the member store once per user keeps mapping cheap.
pub(crate) struct NameCache {
    room: Room,
    own_user_id: OwnedUserId,
    names: HashMap<OwnedUserId, String>,
    /// Events whose replied-to message still has to be fetched, and those that
    /// were already asked for, so each is requested once. An event leaves the
    /// second set when its quote has arrived, so it is requested again if the
    /// timeline is rebuilt and loses it.
    wanted_replies: Vec<OwnedEventId>,
    requested_replies: HashSet<OwnedEventId>,
}

impl NameCache {
    pub(crate) fn new(room: Room) -> Self {
        Self {
            own_user_id: room.own_user_id().to_owned(),
            room,
            names: HashMap::new(),
            wanted_replies: Vec::new(),
            requested_replies: HashSet::new(),
        }
    }

    /// Events (the replies, not the originals) whose quoted message the SDK has
    /// not looked up. Pass each to `Timeline::fetch_details_for_event`.
    pub(crate) fn take_wanted_replies(&mut self) -> Vec<OwnedEventId> {
        std::mem::take(&mut self.wanted_replies)
    }

    pub(crate) async fn resolve(&mut self, user_id: &UserId) -> String {
        if let Some(name) = self.names.get(user_id) {
            return name.clone();
        }
        let name = match self.room.get_member_no_sync(user_id).await {
            Ok(Some(member)) => member
                .display_name()
                .map(str::to_owned)
                .unwrap_or_else(|| fallback_name(user_id.as_str())),
            _ => fallback_name(user_id.as_str()),
        };
        self.names.insert(user_id.to_owned(), name.clone());
        name
    }

    /// Looks up the names that items need but the SDK did not provide: receipt
    /// users and senders whose profile is not loaded yet.
    async fn warm_up<'a>(&mut self, items: impl IntoIterator<Item = &'a Arc<SdkItem>>) {
        for item in items {
            if let Some(event) = item.as_event() {
                if !matches!(event.sender_profile(), TimelineDetails::Ready(_)) {
                    self.resolve(event.sender()).await;
                }
                for user_id in event.read_receipts().keys() {
                    self.resolve(user_id).await;
                }
                for user_id in message_actions::related_users(event) {
                    self.resolve(&user_id).await;
                }
                if let Some(event_id) = event.event_id() {
                    if !message_actions::needs_reply_details(event) {
                        self.requested_replies.remove(event_id);
                    } else if self.requested_replies.insert(event_id.to_owned()) {
                        self.wanted_replies.push(event_id.to_owned());
                    }
                }
            }
        }
    }

    fn cached(&self, user_id: &UserId) -> UserRef {
        UserRef {
            id: user_id.to_string(),
            name: self
                .names
                .get(user_id)
                .cloned()
                .unwrap_or_else(|| fallback_name(user_id.as_str())),
            avatar_url: None,
        }
    }

    pub(crate) async fn map_items<'a>(
        &mut self,
        items: impl IntoIterator<Item = &'a Arc<SdkItem>> + Clone,
    ) -> Vec<TimelineItem> {
        self.warm_up(items.clone()).await;
        items.into_iter().map(|item| self.map_item(item)).collect()
    }

    pub(crate) async fn map_diffs(
        &mut self,
        diffs: Vec<VectorDiff<Arc<SdkItem>>>,
    ) -> Vec<TimelineDiff> {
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

    fn map_event(&self, event: &EventTimelineItem) -> EventItem {
        let sender_id = event.sender();
        let (sender_name, sender_avatar) = match event.sender_profile() {
            TimelineDetails::Ready(profile) => (
                profile.display_name.clone(),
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

        let mut content = map_content(event.content(), &sender_name);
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
            send_state: event.send_state().map_or(SendState::Sent, map_send_state),
            read_receipts: receipts.into_iter().map(|(_, user)| user).collect(),
            content,
            category: category_of(event.content()),
            mentions_me: mentions_me(event.content(), &self.own_user_id),
            relations: message_actions::map_relations(event, &self.own_user_id, &|user| {
                self.cached(user).name
            }),
        }
    }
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

/// Whether mentions of `users` (and of the whole room if `room`) include `own`.
fn names_user<'a>(mut users: impl Iterator<Item = &'a str>, room: bool, own: &str) -> bool {
    room || users.any(|user| user == own)
}

/// Most recent receipt first; receipts without a timestamp go last. Ties keep
/// their order so the result is stable.
fn order_receipts(receipts: &mut [(Option<u64>, UserRef)]) {
    receipts.sort_by_key(|(ts, _)| std::cmp::Reverse(*ts));
}

fn map_send_state(state: &EventSendState) -> SendState {
    match state {
        EventSendState::NotSentYet { .. } => SendState::Sending,
        EventSendState::SendingFailed { error, .. } => SendState::Failed {
            error: error.to_string(),
        },
        EventSendState::Sent { .. } => SendState::Sent,
    }
}

/// The local part of a Matrix ID (`@alice:example.org` → `alice`).
pub(crate) fn fallback_name(user_id: &str) -> String {
    let id = user_id.strip_prefix('@').unwrap_or(user_id);
    id.split(':').next().unwrap_or(id).to_owned()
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
            if is_notification_event(&event_type.to_string()) =>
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
            MsgLikeKind::Redacted => EventContent::Redacted,
            MsgLikeKind::UnableToDecrypt(_) => EventContent::UnableToDecrypt,
            MsgLikeKind::Other(_) => EventContent::Placeholder("[Unsupported message]".into()),
            MsgLikeKind::LiveLocation(_) => EventContent::Placeholder("[Live location]".into()),
        },
        TimelineItemContent::MembershipChange(change) => {
            let name = change
                .display_name()
                .unwrap_or_else(|| fallback_name(change.user_id().as_str()));
            EventContent::State(describe_membership(change.change(), &name))
        }
        TimelineItemContent::ProfileChange(change) => {
            let name = fallback_name(change.user_id().as_str());
            let old_name = change
                .displayname_change()
                .and_then(|c| c.old.clone())
                .unwrap_or(name);
            EventContent::State(describe_profile_change(
                &old_name,
                change.displayname_change().map(|c| c.new.as_deref()),
                change.avatar_url_change().is_some(),
            ))
        }
        TimelineItemContent::OtherState(state) => {
            EventContent::State(describe_other_state(state.content(), sender))
        }
        TimelineItemContent::FailedToParseMessageLike { event_type, .. } => {
            let event_type = event_type.to_string();
            if is_notification_event(&event_type) {
                // The SDK cannot parse the current invitation format (it lacks
                // `notification_type`), so it arrives here as a failure.
                EventContent::State(call_started(sender))
            } else {
                EventContent::Placeholder(format!("[Unsupported event: {event_type}]"))
            }
        }
        TimelineItemContent::FailedToParseState { event_type, .. } => {
            EventContent::Placeholder(format!("[Unsupported event: {event_type}]"))
        }
        TimelineItemContent::CallInvite | TimelineItemContent::RtcNotification { .. } => {
            EventContent::State(call_started(sender))
        }
    }
}

/// Slot the call opens in (`org.matrix.msc4143.rtc.slot`) and the membership
/// of each participant (`org.matrix.msc3401.call.member`, pre-2026 format).
/// Both are call plumbing, so the timeline drops them; a call shows up through
/// its invitation instead.
const CALL_PLUMBING_EVENT_TYPES: [&str; 2] = [
    "org.matrix.msc4143.rtc.slot",
    "org.matrix.msc3401.call.member",
];

/// Whether the timeline leaves this event out altogether.
pub(crate) fn is_call_plumbing_event(event_type: &str) -> bool {
    CALL_PLUMBING_EVENT_TYPES.contains(&event_type)
}

/// The one line that stands in for a call invitation.
pub(crate) fn call_started(sender: &str) -> String {
    format!("{sender} started a call")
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
        MessageType::Location(c) => EventContent::Placeholder(format!("[Location] {}", c.body)),
        other => EventContent::Placeholder(format!("[Unsupported message] {}", other.body())),
    }
}

fn formatted_html(
    formatted: Option<&matrix_sdk::ruma::events::room::message::FormattedBody>,
) -> Option<String> {
    formatted
        .filter(|f| f.format == MessageFormat::Html)
        .map(|f| f.body.clone())
}

/// `name` is the member the change is about.
pub(crate) fn describe_membership(change: Option<MembershipChange>, name: &str) -> String {
    use MembershipChange::*;
    match change {
        Some(Joined) => format!("{name} joined the room"),
        Some(Left) => format!("{name} left the room"),
        Some(Banned) => format!("{name} was banned"),
        Some(Unbanned) => format!("{name} was unbanned"),
        Some(Kicked) => format!("{name} was removed"),
        Some(KickedAndBanned) => format!("{name} was removed and banned"),
        Some(Invited) => format!("{name} was invited"),
        Some(InvitationAccepted) => format!("{name} accepted the invitation"),
        Some(InvitationRejected) => format!("{name} declined the invitation"),
        Some(InvitationRevoked) => format!("The invitation for {name} was withdrawn"),
        Some(Knocked) => format!("{name} asked to join"),
        Some(KnockAccepted) => format!("{name} was let in"),
        Some(KnockRetracted) => format!("{name} withdrew the request to join"),
        Some(KnockDenied) => format!("The request of {name} to join was declined"),
        Some(None | Error | NotImplemented) | Option::None => {
            format!("{name} changed their membership")
        }
    }
}

/// `old_name` is the name before the change; `new_name` is `Some(None)` if the
/// display name was removed and `None` if it did not change.
pub(crate) fn describe_profile_change(
    old_name: &str,
    new_name: Option<Option<&str>>,
    avatar_changed: bool,
) -> String {
    match (new_name, avatar_changed) {
        (Some(Some(new)), _) => format!("{old_name} changed their name to {new}"),
        (Some(None), _) => format!("{old_name} removed their display name"),
        (None, true) => format!("{old_name} changed their avatar"),
        (None, false) => format!("{old_name} updated their profile"),
    }
}

/// `actor` is whoever sent the state event.
pub(crate) fn describe_other_state(
    content: &AnyOtherStateEventContentChange,
    actor: &str,
) -> String {
    use AnyOtherStateEventContentChange as C;
    macro_rules! original {
        ($change:expr) => {
            match $change {
                StateEventContentChange::Original { content, .. } => Some(content),
                StateEventContentChange::Redacted(_) => None,
            }
        };
    }
    match content {
        C::RoomName(change) => match original!(change) {
            Some(c) if !c.name.is_empty() => format!("{actor} changed the room name to {}", c.name),
            Some(_) => format!("{actor} removed the room name"),
            None => format!("{actor} changed the room name"),
        },
        C::RoomTopic(change) => match original!(change) {
            Some(c) if !c.topic.is_empty() => {
                format!("{actor} changed the topic to {}", c.topic)
            }
            Some(_) => format!("{actor} removed the topic"),
            None => format!("{actor} changed the topic"),
        },
        C::RoomAvatar(_) => format!("{actor} changed the room avatar"),
        C::RoomCreate(_) => format!("{actor} created the room"),
        C::RoomEncryption(_) => format!("{actor} turned on end-to-end encryption"),
        C::RoomCanonicalAlias(_) => format!("{actor} changed the room address"),
        C::RoomHistoryVisibility(_) => format!("{actor} changed who can read the history"),
        C::RoomJoinRules(_) => format!("{actor} changed who can join the room"),
        C::RoomGuestAccess(_) => format!("{actor} changed guest access"),
        C::RoomPowerLevels(_) => format!("{actor} changed the permissions"),
        C::RoomPinnedEvents(_) => format!("{actor} changed the pinned messages"),
        C::RoomTombstone(_) => format!("{actor} upgraded this room"),
        C::SpaceChild(_) | C::SpaceParent(_) => format!("{actor} changed the space structure"),
        _ => format!("{actor} updated the room settings"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::room::message::{
        ImageMessageEventContent, RoomMessageEventContent,
    };
    use matrix_sdk::ruma::events::room::name::RoomNameEventContent;
    use matrix_sdk::ruma::owned_mxc_uri;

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

    #[test]
    fn membership_sentences() {
        assert_eq!(
            describe_membership(Some(MembershipChange::Joined), "Alice"),
            "Alice joined the room"
        );
        assert_eq!(
            describe_membership(Some(MembershipChange::Kicked), "Bob"),
            "Bob was removed"
        );
        assert_eq!(
            describe_membership(None, "Eve"),
            "Eve changed their membership"
        );
    }

    #[test]
    fn profile_change_sentences() {
        assert_eq!(
            describe_profile_change("Al", Some(Some("Alice")), false),
            "Al changed their name to Alice"
        );
        assert_eq!(
            describe_profile_change("Alice", Some(None), false),
            "Alice removed their display name"
        );
        assert_eq!(
            describe_profile_change("Alice", None, true),
            "Alice changed their avatar"
        );
    }

    #[test]
    fn room_name_change_sentence() {
        let content =
            AnyOtherStateEventContentChange::RoomName(StateEventContentChange::Original {
                content: RoomNameEventContent::new("Lounge".into()),
                prev_content: None,
            });
        assert_eq!(
            describe_other_state(&content, "Alice"),
            "Alice changed the room name to Lounge"
        );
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
            mentions_me: false,
            relations: Default::default(),
        };
        let state = |category| event(category, EventContent::State("x".into()));
        let defaults = TimelineFilter::from_settings(&crate::settings::Settings::default());
        // Profile changes are hidden by default, like in the previous client.
        assert!(defaults.shows(&state(EventCategory::Membership)));
        assert!(!defaults.shows(&state(EventCategory::Profile)));
        assert!(defaults.shows(&state(EventCategory::RoomDetails)));
        assert!(defaults.shows(&state(EventCategory::Call)));
        assert!(!defaults.shows(&state(EventCategory::Hidden)));
        assert!(!defaults.shows(&event(EventCategory::Message, EventContent::Redacted)));
        assert!(defaults.shows(&event(
            EventCategory::Message,
            EventContent::UnableToDecrypt
        )));

        let all = TimelineFilter::SHOW_ALL;
        assert!(all.shows(&state(EventCategory::Hidden)));
        assert!(all.shows(&event(EventCategory::Message, EventContent::Redacted)));
        let no_members = TimelineFilter {
            hide_membership: true,
            ..all
        };
        assert!(!no_members.shows(&state(EventCategory::Membership)));
        assert!(no_members.shows(&state(EventCategory::Profile)));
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
            EventContent::State("Alice started a call".into())
        );
        assert_eq!(
            map_content(&failed_to_parse("m.rtc.notification"), "Alice"),
            EventContent::State("Alice started a call".into())
        );
    }

    #[test]
    fn other_unparsable_events_stay_unsupported() {
        assert_eq!(
            map_content(&failed_to_parse("org.example.thing"), "Alice"),
            EventContent::Placeholder("[Unsupported event: org.example.thing]".into())
        );
    }

    #[test]
    fn legacy_call_invite_reads_as_a_call_start() {
        assert_eq!(
            map_content(&TimelineItemContent::CallInvite, "Bob"),
            EventContent::State("Bob started a call".into())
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
}
