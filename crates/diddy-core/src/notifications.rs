use diddy_i18n::t;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use matrix_sdk::deserialized_responses::{EncryptionInfo, RawAnySyncOrStrippedTimelineEvent};
use matrix_sdk::ruma::{
    MilliSecondsSinceUnixEpoch, OwnedEventId, UserId,
    events::{
        AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent,
        receipt::{ReceiptEventContent, ReceiptThread, ReceiptType, SyncReceiptEvent},
        room::message::{
            EmoteMessageEventContent, MessageFormat, MessageType, NoticeMessageEventContent,
            OriginalSyncRoomMessageEvent, Relation, RoomMessageEventContent,
            TextMessageEventContent,
        },
    },
    push::Action,
};
use matrix_sdk::{Client, Room, RoomState};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation as _;

use crate::CoreEvent;
use crate::events::{ReadMark, ReadThread};
use crate::message_actions::quote_text;
use crate::retention::is_expired;
use crate::service::known_cutoff;
use crate::settings::NotificationContent;
use crate::trust::{self, TrustWarning};

const RECENT_EVENTS: usize = 512;
pub(crate) const NAME_LIMIT: usize = 60;
const PREVIEW_LIMIT: usize = 160;

struct Preferences {
    enabled: bool,
    content: NotificationContent,
    focused_room: Option<String>,
}

pub(crate) struct Notifications {
    started_at: MilliSecondsSinceUnixEpoch,
    preferences: Mutex<Preferences>,
}

impl Notifications {
    pub(crate) fn new() -> Self {
        Self {
            started_at: MilliSecondsSinceUnixEpoch::now(),
            preferences: Mutex::new(Preferences {
                enabled: true,
                content: NotificationContent::default(),
                focused_room: None,
            }),
        }
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.preferences
            .lock()
            .expect("notification preferences")
            .enabled = enabled;
    }

    pub(crate) fn set_content(&self, content: NotificationContent) {
        self.preferences
            .lock()
            .expect("notification preferences")
            .content = content;
    }

    fn content(&self) -> NotificationContent {
        self.preferences
            .lock()
            .expect("notification preferences")
            .content
    }

    pub(crate) fn set_focused_room(&self, room_id: Option<String>) {
        self.preferences
            .lock()
            .expect("notification preferences")
            .focused_room = room_id;
    }

    pub(crate) fn enabled(&self) -> bool {
        self.preferences
            .lock()
            .expect("notification preferences")
            .enabled
    }

    pub(crate) fn allows_room(&self, room_id: &str) -> bool {
        let preferences = self.preferences.lock().expect("notification preferences");
        preferences.enabled && preferences.focused_room.as_deref() != Some(room_id)
    }

    pub(crate) async fn register(
        self: &Arc<Self>,
        client: &Client,
        events: async_channel::Sender<CoreEvent>,
    ) {
        watch_seen(client, events.clone());
        let marked = watch_marks(client);
        let notifications = self.clone();
        let recent = Arc::new(Mutex::new(VecDeque::new()));
        // Sliding sync evaluates push rules on the decrypted event when keys
        // are available, and on the encrypted event otherwise.
        client
            .register_notification_handler(move |notification, room, _| {
                let notifications = notifications.clone();
                let events = events.clone();
                let recent = recent.clone();
                let marked = marked.clone();
                async move {
                    // The actions come from the push rules, so a muted or
                    // mentions-only room is already filtered here.
                    if room.state() != RoomState::Joined || !should_notify(&notification.actions) {
                        return;
                    }

                    let RawAnySyncOrStrippedTimelineEvent::Sync(raw) = notification.event else {
                        return;
                    };
                    let Ok(event) = raw.deserialize() else {
                        return;
                    };
                    let content = raw.get_field::<Value>("content").ok().flatten();
                    let thread_root = content.as_ref().and_then(thread_root);
                    let Some(preview) = &message_preview(&event) else {
                        return;
                    };
                    let room_id = room.room_id().as_str();
                    let sender = event.sender();
                    if !is_live(
                        notifications.started_at,
                        event.origin_server_ts(),
                        sender == room.own_user_id(),
                    ) || !remember(&recent, event.event_id().to_owned())
                        || !notifications.allows_room(room_id)
                    {
                        return;
                    }

                    // All lookups use the local store so sync doesn't wait on
                    // a request for a profile or extra room state.
                    // A message that arrives late may be past the room's
                    // retention time already.
                    if matches!(event, AnySyncTimelineEvent::MessageLike(_))
                        && is_expired(
                            event.origin_server_ts().get().into(),
                            known_cutoff(&room).await,
                        )
                    {
                        return;
                    }
                    let display_name = crate::room_state::member_display_name(&room, sender).await;
                    let name = display_name
                        .as_deref()
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or(sender.as_str());
                    let room_name = if room.is_direct().await.unwrap_or(false) {
                        None
                    } else {
                        Some(crate::room_state::room_name(&room).await)
                    };
                    let is_marked = marked
                        .lock()
                        .expect("marked messages")
                        .iter()
                        .any(|id| id == event.event_id());
                    let (title, body) = notification_text(
                        notifications.content(),
                        name,
                        room_name.as_deref(),
                        preview,
                        is_marked,
                    );
                    if notifications.allows_room(room_id) {
                        let _ = events.try_send(CoreEvent::Notification {
                            room_id: room_id.to_owned(),
                            event_id: event.event_id().to_string(),
                            thread_root,
                            sent_ts_ms: event.origin_server_ts().get().into(),
                            title,
                            body,
                            is_highlight: notification.actions.iter().any(Action::is_highlight),
                            with_sound: with_sound(&notification.actions),
                        });
                    }
                }
            })
            .await;
    }
}

/// The messages that came in last with a mark (see `trust`). A notification
/// handler does not hear how its message was encrypted. Event handlers do, and
/// the SDK runs them first.
fn watch_marks(client: &Client) -> Arc<Mutex<VecDeque<OwnedEventId>>> {
    let marked = Arc::new(Mutex::new(VecDeque::new()));
    let seen = marked.clone();
    client.add_event_handler(
        move |event: OriginalSyncRoomMessageEvent, room: Room, info: Option<EncryptionInfo>| {
            let seen = seen.clone();
            async move {
                let warning = match info {
                    Some(info) => trust::of_encryption(&info),
                    None => trust::of_clear(&room, event.origin_server_ts.get().into()).await,
                };
                if warning.is_some_and(TrustWarning::marks_message) {
                    remember(&seen, event.event_id);
                }
            }
        },
    );
    marked
}

/// Reports what shows that the user has seen a room: their own read receipts
/// and the messages they send, from this or any other device. They withdraw
/// the notifications about it.
fn watch_seen(client: &Client, events: async_channel::Sender<CoreEvent>) {
    let receipts = events.clone();
    client.add_event_handler(move |event: SyncReceiptEvent, room: Room| {
        for mark in own_receipts(&event.content, room.own_user_id()) {
            let _ = receipts.try_send(CoreEvent::Seen {
                room_id: room.room_id().to_string(),
                mark,
            });
        }
        async {}
    });
    client.add_event_handler(move |event: OriginalSyncRoomMessageEvent, room: Room| {
        let own = event.sender == room.own_user_id();
        let sent_ts_ms = event.origin_server_ts.get().into();
        if let Some(mark) = own.then(|| own_reply(&event.content, sent_ts_ms)).flatten() {
            let _ = events.try_send(CoreEvent::Seen {
                room_id: room.room_id().to_string(),
                mark,
            });
        }
        async {}
    });
}

/// The read receipts of the user `me` in a receipt event, public and private.
fn own_receipts(content: &ReceiptEventContent, me: &UserId) -> Vec<ReadMark> {
    let mut marks = Vec::new();
    for (event_id, by_type) in &content.0 {
        for (kind, by_user) in by_type {
            if !matches!(kind, ReceiptType::Read | ReceiptType::ReadPrivate) {
                continue;
            }
            let Some(receipt) = by_user.get(me) else {
                continue;
            };
            let thread = match &receipt.thread {
                ReceiptThread::Unthreaded => ReadThread::All,
                ReceiptThread::Main => ReadThread::Main,
                ReceiptThread::Thread(root) => ReadThread::Thread(root.to_string()),
                _ => continue,
            };
            marks.push(ReadMark::Receipt {
                event_id: event_id.to_string(),
                thread,
                ts_ms: receipt.ts.map(|ts| ts.get().into()),
            });
        }
    }
    marks
}

/// What a message of the user's own shows. An edit of an old message says
/// nothing about the newer ones.
fn own_reply(content: &RoomMessageEventContent, sent_ts_ms: u64) -> Option<ReadMark> {
    let thread_root = match &content.relates_to {
        Some(Relation::Replacement(_)) => return None,
        Some(Relation::Thread(thread)) => Some(thread.event_id.to_string()),
        _ => None,
    };
    Some(ReadMark::Reply {
        thread_root,
        ts_ms: sent_ts_ms,
    })
}

/// The root of the thread an event's content puts it in. Encrypted events say
/// so in the clear.
fn thread_root(content: &Value) -> Option<String> {
    let relation = content.get("m.relates_to")?;
    if relation.get("rel_type")?.as_str()? != "m.thread" {
        return None;
    }
    Some(relation.get("event_id")?.as_str()?.to_owned())
}

fn should_notify(actions: &[Action]) -> bool {
    actions.iter().any(Action::should_notify)
}

fn with_sound(actions: &[Action]) -> bool {
    actions.iter().any(|action| action.sound().is_some())
}

fn is_live(
    started_at: MilliSecondsSinceUnixEpoch,
    event_time: MilliSecondsSinceUnixEpoch,
    own_message: bool,
) -> bool {
    !own_message && event_time > started_at
}

fn remember(recent: &Mutex<VecDeque<OwnedEventId>>, event_id: OwnedEventId) -> bool {
    let mut recent = recent.lock().expect("recent notification events");
    if recent.contains(&event_id) {
        return false;
    }
    if recent.len() == RECENT_EVENTS {
        recent.pop_front();
    }
    recent.push_back(event_id);
    true
}

fn message_preview(event: &AnySyncTimelineEvent) -> Option<String> {
    match event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
            SyncMessageLikeEvent::Original(message),
        )) => Some(match &message.content.msgtype {
            MessageType::Text(TextMessageEventContent {
                body, formatted, ..
            })
            | MessageType::Notice(NoticeMessageEventContent {
                body, formatted, ..
            })
            | MessageType::Emote(EmoteMessageEventContent {
                body, formatted, ..
            }) => {
                let html = formatted
                    .as_ref()
                    .filter(|formatted| formatted.format == MessageFormat::Html);
                quote_text(body, html.map(|html| html.body.as_str()))
            }
            other => other.body().to_owned(),
        }),
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomEncrypted(
            SyncMessageLikeEvent::Original(_),
        )) => Some(t!("Encrypted message").to_owned()),
        _ => None,
    }
}

/// The title and body of the notification about a message, with as much of it
/// as `content` allows. The room is left out for a direct message (`None`). If
/// the message is `marked`, the notification that names its sender is as well.
fn notification_text(
    content: NotificationContent,
    sender: &str,
    room: Option<&str>,
    preview: &str,
    marked: bool,
) -> (String, String) {
    if content == NotificationContent::Minimal {
        // No name at all: the title is the app's.
        return ("Diddy".into(), t!("New message").into());
    }
    let sender = single_line(sender, NAME_LIMIT);
    let title = match room.map(|name| single_line(name, NAME_LIMIT)) {
        Some(room) if !room.is_empty() => format!("{sender} — {room}"),
        _ => sender,
    };
    let body = match content {
        NotificationContent::Full => single_line(preview, PREVIEW_LIMIT),
        _ => String::new(),
    };
    let body = if body.is_empty() {
        t!("New message").into()
    } else {
        body
    };
    let body = if marked { format!("⚠ {body}") } else { body };
    (title, body)
}

pub(crate) fn single_line(text: &str, limit: usize) -> String {
    let text: String = text
        .chars()
        .filter(|character| {
            (!character.is_control() || character.is_whitespace())
                && !crate::visible_text::is_hidden_format(*character)
        })
        .collect();
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((end, _)) = line.grapheme_indices(true).nth(limit) {
        // Count the ellipsis as part of the preview limit.
        let previous = line[..end]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(index, _)| index);
        line.truncate(previous);
        line.push('…');
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NotificationLevel;
    use matrix_sdk::ruma::{
        RoomId, UserId, event_id,
        push::{
            EventMatchConditionData, NewConditionalPushRule, NewPatternedPushRule, NewPushRule,
            NewSimplePushRule, PredefinedUnderrideRuleId, PushCondition, PushConditionRoomCtx,
            RuleKind, Ruleset,
        },
        room_id,
        serde::Raw,
        uint,
    };

    #[test]
    fn only_sound_mode_requests_a_sound() {
        use crate::notify_modes::{NotifyMode, actions_for};

        for highlight in [false, true] {
            assert!(with_sound(&actions_for(NotifyMode::Sound, highlight)));
            assert!(!with_sound(&actions_for(NotifyMode::Silent, highlight)));
            assert!(!with_sound(&actions_for(NotifyMode::Off, highlight)));
        }
    }

    #[test]
    fn default_rules_sound_for_direct_chats_and_user_mentions() {
        use crate::notify_modes::NotifyTarget;

        let rules = Ruleset::server_default(&UserId::parse(ME).unwrap());
        for (target, expected) in [
            (NotifyTarget::DirectChats, true),
            (NotifyTarget::Rooms, false),
            (NotifyTarget::MentionUserId, true),
            (NotifyTarget::MentionRoom, false),
        ] {
            let (kind, id) = target.rule();
            let rule = rules.get(kind, id).unwrap();
            assert_eq!(with_sound(rule.actions()), expected, "{target:?}");
        }
    }

    #[test]
    fn only_live_messages_from_other_users_are_eligible() {
        let start = MilliSecondsSinceUnixEpoch(uint!(100));
        assert!(!is_live(
            start,
            MilliSecondsSinceUnixEpoch(uint!(99)),
            false
        ));
        assert!(!is_live(start, start, false));
        assert!(!is_live(
            start,
            MilliSecondsSinceUnixEpoch(uint!(101)),
            true
        ));
        assert!(is_live(
            start,
            MilliSecondsSinceUnixEpoch(uint!(101)),
            false
        ));
    }

    #[test]
    fn a_notification_shows_what_the_message_shows() {
        let preview = |content: Value| {
            let event = serde_json::json!({
                "type": "m.room.message", "event_id": "$a", "sender": "@ava:example.org",
                "origin_server_ts": 1, "content": content,
            });
            message_preview(&serde_json::from_value(event).unwrap())
        };
        for kind in ["m.text", "m.notice", "m.emote"] {
            let content = serde_json::json!({
                "msgtype": kind, "body": "it is ||Dave||",
                "format": "org.matrix.custom.html",
                "formatted_body": "it is <span data-mx-spoiler>Dave</span>",
            });
            assert_eq!(
                preview(content).as_deref(),
                Some("it is [Spoiler]"),
                "{kind}"
            );
        }
        let reply = serde_json::json!({
            "msgtype": "m.text", "body": "> <@bob:example.org> where?\n\nhere",
        });
        assert_eq!(preview(reply).as_deref(), Some("here"));
        let file = serde_json::json!({
            "msgtype": "m.file", "body": "plan.pdf", "url": "mxc://example.org/a",
        });
        assert_eq!(preview(file).as_deref(), Some("plan.pdf"));
    }

    #[test]
    fn only_the_room_in_the_focused_window_is_suppressed() {
        let notifications = Notifications::new();
        notifications.set_focused_room(Some("!open".into()));
        assert!(!notifications.allows_room("!open"));
        assert!(notifications.allows_room("!other"));
        notifications.set_focused_room(None);
        assert!(notifications.allows_room("!open"));
        notifications.set_enabled(false);
        assert!(!notifications.allows_room("!open"));
    }

    #[test]
    fn repeated_sync_events_only_notify_once() {
        let recent = Mutex::new(VecDeque::new());
        assert!(remember(&recent, event_id!("$first").to_owned()));
        assert!(remember(&recent, event_id!("$second").to_owned()));
        assert!(!remember(&recent, event_id!("$first").to_owned()));
    }

    #[test]
    fn only_the_users_own_read_receipts_are_taken() {
        let content: ReceiptEventContent = serde_json::from_value(serde_json::json!({
            "$one": {
                "m.read": {
                    "@me:example.org": { "ts": 5 },
                    "@bob:example.org": { "ts": 6 },
                },
            },
            "$two": {
                "m.read.private": { "@me:example.org": { "ts": 7, "thread_id": "main" } },
            },
            "$three": {
                "m.read": { "@me:example.org": { "thread_id": "$root" } },
            },
            "$four": { "m.read": { "@bob:example.org": { "ts": 8 } } },
        }))
        .unwrap();
        let receipt = |event: &str, thread, ts_ms| ReadMark::Receipt {
            event_id: event.into(),
            thread,
            ts_ms,
        };
        let marks = own_receipts(&content, &UserId::parse(ME).unwrap());
        assert_eq!(marks.len(), 3);
        for expected in [
            receipt("$one", ReadThread::All, Some(5)),
            receipt("$two", ReadThread::Main, Some(7)),
            receipt("$three", ReadThread::Thread("$root".into()), None),
        ] {
            assert!(marks.contains(&expected), "{expected:?}");
        }
    }

    #[test]
    fn an_own_message_is_a_reply_where_it_is_unless_it_edits() {
        let content = |relates_to: Value| -> RoomMessageEventContent {
            let mut json = serde_json::json!({ "msgtype": "m.text", "body": "ok" });
            if !relates_to.is_null() {
                json["m.relates_to"] = relates_to;
                json["m.new_content"] = serde_json::json!({ "msgtype": "m.text", "body": "ok" });
            }
            serde_json::from_value(json).unwrap()
        };
        let reply = |thread_root: Option<&str>| {
            Some(ReadMark::Reply {
                thread_root: thread_root.map(str::to_owned),
                ts_ms: 9,
            })
        };
        assert_eq!(own_reply(&content(Value::Null), 9), reply(None));
        let thread = serde_json::json!({ "rel_type": "m.thread", "event_id": "$root" });
        assert_eq!(own_reply(&content(thread), 9), reply(Some("$root")));
        let edit = serde_json::json!({ "rel_type": "m.replace", "event_id": "$old" });
        assert_eq!(own_reply(&content(edit), 9), None);
    }

    #[test]
    fn the_thread_of_an_event_is_read_from_its_content() {
        let in_thread = serde_json::json!({
            "m.relates_to": { "rel_type": "m.thread", "event_id": "$root" },
        });
        assert_eq!(thread_root(&in_thread).as_deref(), Some("$root"));
        let reaction = serde_json::json!({
            "m.relates_to": { "rel_type": "m.annotation", "event_id": "$x" },
        });
        assert_eq!(thread_root(&reaction), None);
        assert_eq!(thread_root(&serde_json::json!({ "body": "hi" })), None);
    }

    const FULL: NotificationContent = NotificationContent::Full;

    #[test]
    fn text_for_rooms_and_direct_messages() {
        assert_eq!(
            notification_text(
                FULL,
                " Alice ",
                Some("Project\n chat"),
                "Hello\tworld",
                false
            ),
            ("Alice — Project chat".into(), "Hello world".into()),
        );
        assert_eq!(
            notification_text(FULL, "Alice", None, "Encrypted message", false),
            ("Alice".into(), "Encrypted message".into()),
        );
        assert_eq!(
            notification_text(FULL, "Alice", None, " \n ", false).1,
            "New message"
        );
    }

    #[test]
    fn sender_and_room_leave_the_message_out() {
        let level = NotificationContent::SenderAndRoom;
        assert_eq!(
            notification_text(level, "Alice", Some("Project"), "the secret plan", false),
            ("Alice — Project".into(), "New message".into()),
        );
        assert_eq!(
            notification_text(level, "Alice", None, "the secret plan", false),
            ("Alice".into(), "New message".into()),
        );
        // A name still cannot turn the title around.
        assert_eq!(
            notification_text(level, "Mallory\u{202E}x", Some("R"), "hi", false).0,
            "Malloryx — R",
        );
    }

    #[test]
    fn a_marked_message_has_its_mark_next_to_its_sender() {
        let body = |level| notification_text(level, "Alice", None, "Send money", true).1;
        assert_eq!(body(FULL), "⚠ Send money");
        assert_eq!(body(NotificationContent::SenderAndRoom), "⚠ New message");
        assert_eq!(body(NotificationContent::Minimal), "New message");
    }

    #[test]
    fn the_lowest_level_names_nobody() {
        for (room, preview) in [
            (Some("Project"), "the secret plan"),
            (None, "Encrypted message"),
        ] {
            let (title, body) =
                notification_text(NotificationContent::Minimal, "Alice", room, preview, true);
            assert_eq!(body, "New message");
            for secret in ["Alice", "Project", "secret", "Encrypted"] {
                assert!(
                    !title.contains(secret) && !body.contains(secret),
                    "{secret}"
                );
            }
        }
    }

    const ME: &str = "@me:example.org";

    /// The server's default rules, a keyword, and what the SDK writes for a
    /// room set to `level`.
    fn push_rules(room_id: &RoomId, level: NotificationLevel) -> Ruleset {
        let mut rules = Ruleset::server_default(&UserId::parse(ME).unwrap());
        let keyword = NewPatternedPushRule::new("deploy".into(), "deploy".into(), notify());
        rules
            .insert(NewPushRule::Content(keyword), None, None)
            .unwrap();
        let room_rule = match level {
            NotificationLevel::Default => return rules,
            NotificationLevel::AllMessages => {
                NewPushRule::Room(NewSimplePushRule::new(room_id.to_owned(), notify()))
            }
            NotificationLevel::MentionsOnly => {
                NewPushRule::Room(NewSimplePushRule::new(room_id.to_owned(), Vec::new()))
            }
            NotificationLevel::Mute => NewPushRule::Override(NewConditionalPushRule::new(
                room_id.to_string(),
                vec![PushCondition::EventMatch(EventMatchConditionData::new(
                    "room_id".into(),
                    room_id.to_string(),
                ))],
                Vec::new(),
            )),
        };
        rules.insert(room_rule, None, None).unwrap();
        rules
    }

    fn notify() -> Vec<Action> {
        vec![Action::Notify]
    }

    /// Whether a plain message, a mention and a keyword message notify.
    async fn notifies(rules: &Ruleset, room_id: &RoomId) -> [bool; 3] {
        let context = PushConditionRoomCtx::new(
            room_id.to_owned(),
            uint!(5),
            UserId::parse(ME).unwrap(),
            "Me".into(),
        );
        let mut results = [false; 3];
        let messages = [
            ("hello", false),
            ("look at this", true),
            ("deploy is done", false),
        ];
        for (result, (body, mentions_me)) in results.iter_mut().zip(messages) {
            let mentions = if mentions_me {
                serde_json::json!({ "user_ids": [ME] })
            } else {
                serde_json::json!({})
            };
            let event = serde_json::json!({
                "type": "m.room.message",
                "event_id": "$event",
                "room_id": room_id,
                "sender": "@bob:example.org",
                "origin_server_ts": 1,
                "content": { "msgtype": "m.text", "body": body, "m.mentions": mentions },
            });
            let event = Raw::<()>::from_json_string(event.to_string()).unwrap();
            *result = should_notify(rules.get_actions(&event, &context).await);
        }
        results
    }

    #[tokio::test]
    async fn notifications_follow_the_room_level() {
        let room = room_id!("!room:example.org");
        for (level, expected) in [
            (NotificationLevel::Default, [true, true, true]),
            (NotificationLevel::AllMessages, [true, true, true]),
            (NotificationLevel::MentionsOnly, [false, true, true]),
            (NotificationLevel::Mute, [false, false, false]),
        ] {
            let rules = push_rules(room, level);
            assert_eq!(notifies(&rules, room).await, expected, "{level:?}");
        }
    }

    #[tokio::test]
    async fn a_room_level_overrides_the_account_default() {
        let room = room_id!("!room:example.org");
        let quiet = |level| {
            let mut rules = push_rules(room, level);
            rules
                .set_actions(
                    RuleKind::Underride,
                    PredefinedUnderrideRuleId::Message,
                    Vec::new(),
                )
                .unwrap();
            rules
        };
        let default = quiet(NotificationLevel::Default);
        assert_eq!(notifies(&default, room).await, [false, true, true]);
        let loud = quiet(NotificationLevel::AllMessages);
        assert_eq!(notifies(&loud, room).await, [true, true, true]);
    }

    #[test]
    fn truncation_keeps_grapheme_clusters_intact() {
        assert_eq!(single_line("abcd", 4), "abcd");
        assert_eq!(single_line("a👩🏽‍💻e\u{301}z", 3), "a👩🏽‍💻…");
    }

    #[test]
    fn names_cannot_turn_the_title_around() {
        let (title, _) = notification_text(
            FULL,
            "Mallory\u{202E}ecilA",
            Some("Room\u{200F}"),
            "hi",
            false,
        );
        assert_eq!(title, "MalloryecilA — Room");
        assert_eq!(single_line("abc\u{2067}def\u{2069}", 4), "abc…");
    }
}
