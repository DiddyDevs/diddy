use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedTimelineEvent;
use matrix_sdk::ruma::{
    MilliSecondsSinceUnixEpoch, OwnedEventId,
    events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent, SyncMessageLikeEvent},
    push::Action,
};
use matrix_sdk::{Client, RoomState};
use unicode_segmentation::UnicodeSegmentation as _;

use crate::CoreEvent;

const RECENT_EVENTS: usize = 512;
pub(crate) const NAME_LIMIT: usize = 60;
const PREVIEW_LIMIT: usize = 160;

struct Preferences {
    enabled: bool,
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
        let notifications = self.clone();
        let recent = Arc::new(Mutex::new(VecDeque::new()));
        // Sliding sync evaluates push rules on the decrypted event when keys
        // are available, and on the encrypted event otherwise.
        client
            .register_notification_handler(move |notification, room, _| {
                let notifications = notifications.clone();
                let events = events.clone();
                let recent = recent.clone();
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
                    let Some(preview) = message_preview(&event) else {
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

                    // Both lookups use the local store so sync doesn't wait on
                    // a request for a profile or extra room state.
                    let member = room.get_member_no_sync(sender).await.ok().flatten();
                    let name = member
                        .as_ref()
                        .and_then(|member| member.display_name())
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or(sender.as_str());
                    let room_name = if room.is_direct().await.unwrap_or(false) {
                        None
                    } else {
                        Some(
                            room.display_name()
                                .await
                                .map_or_else(|_| room_id.to_owned(), |name| name.to_string()),
                        )
                    };
                    let (title, body) = notification_text(name, room_name.as_deref(), preview);
                    if notifications.allows_room(room_id) {
                        let _ = events.try_send(CoreEvent::Notification {
                            room_id: room_id.to_owned(),
                            event_id: event.event_id().to_string(),
                            title,
                            body,
                            is_highlight: notification.actions.iter().any(Action::is_highlight),
                        });
                    }
                }
            })
            .await;
    }
}

fn should_notify(actions: &[Action]) -> bool {
    actions.iter().any(Action::should_notify)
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

fn message_preview(event: &AnySyncTimelineEvent) -> Option<&str> {
    match event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(
            SyncMessageLikeEvent::Original(message),
        )) => Some(message.content.body()),
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomEncrypted(
            SyncMessageLikeEvent::Original(_),
        )) => Some("Encrypted message"),
        _ => None,
    }
}

fn notification_text(sender: &str, room: Option<&str>, preview: &str) -> (String, String) {
    let sender = single_line(sender, NAME_LIMIT);
    let title = match room.map(|name| single_line(name, NAME_LIMIT)) {
        Some(room) if !room.is_empty() => format!("{sender} — {room}"),
        _ => sender,
    };
    let body = single_line(preview, PREVIEW_LIMIT);
    let body = if body.is_empty() {
        "New message".into()
    } else {
        body
    };
    (title, body)
}

pub(crate) fn single_line(text: &str, limit: usize) -> String {
    let text: String = text
        .chars()
        .filter(|character| !character.is_control() || character.is_whitespace())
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
    fn text_for_rooms_and_direct_messages() {
        assert_eq!(
            notification_text(" Alice ", Some("Project\n chat"), "Hello\tworld"),
            ("Alice — Project chat".into(), "Hello world".into()),
        );
        assert_eq!(
            notification_text("Alice", None, "Encrypted message"),
            ("Alice".into(), "Encrypted message".into()),
        );
        assert_eq!(notification_text("Alice", None, " \n ").1, "New message");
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
}
