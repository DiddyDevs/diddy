//! Message retention (#106): the room's `m.room.retention` state event
//! (MSC1763) and which messages Diddy stops showing because of it.
//!
//! What this rests on, read in MSC1763 (still an open proposal) and in
//! Synapse's `docs/message_retention_policies.md` and source:
//!
//! - `max_lifetime` and `min_lifetime` are integers in milliseconds, from 0 to
//!   2^53 - 1, or null. State events are never affected. The age of a message
//!   counts from its `origin_server_ts`, against the newest policy, also for
//!   messages sent before it.
//! - Synapse only acts on it where its admin switched retention on; that is off
//!   by default. It then stops serving expired message events at once and
//!   deletes them with a purge job, once a day unless configured otherwise. It
//!   keeps state events and never deletes the newest event of a room (it hides
//!   that one). Its admin can set a default for rooms without a policy and
//!   limits that the purge jobs keep to.
//! - Synapse reads `m.room.retention`. The `org.matrix.msc1763.retention` of
//!   the proposal's unstable prefix, which the Matrix SDK writes, is ignored by
//!   it, so Diddy does not read or write that one (see `service::retention`).
//!
//! A server that enforces the policy cannot take back what a client already
//! has, and most servers do not enforce it. So Diddy hides expired messages
//! itself. It never redacts or deletes anything.
//!
//! Hiding is deliberately more careful than the servers: anything no client
//! could follow hides nothing, and no policy hides a message younger than
//! [`MIN_HIDE_AFTER_MS`], so a broken or hostile event cannot blank a room, and
//! a clock that is a few minutes off hardly shows.

use diddy_i18n::t;
use serde_json::Value;

/// The state event, with an empty state key.
pub const RETENTION_EVENT: &str = "m.room.retention";

const SECOND_MS: u64 = 1000;
const MINUTE_MS: u64 = 60 * SECOND_MS;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;

/// The youngest a message can be hidden at, whatever the room says.
pub const MIN_HIDE_AFTER_MS: u64 = HOUR_MS;

/// The largest number Matrix allows in an event.
const MAX_LIFETIME_MS: u64 = (1 << 53) - 1;

/// The limits the room settings offer.
pub const PRESETS_MS: [u64; 5] = [DAY_MS, 7 * DAY_MS, 30 * DAY_MS, 90 * DAY_MS, 365 * DAY_MS];

/// How long a room says its messages are kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Retention {
    /// No event, or one without a `max_lifetime`.
    #[default]
    Unlimited,
    /// `max_lifetime` in milliseconds, as written.
    Lifetime(u64),
    /// Something no client can follow: not a whole number in range, zero, or
    /// less than `min_lifetime`.
    Unusable,
}

/// A lifetime as the event may hold it.
fn lifetime(value: &Value) -> Option<u64> {
    value.as_u64().filter(|ms| *ms <= MAX_LIFETIME_MS)
}

/// The value of `key`, unless it is missing or null.
fn set_value<'a>(content: &'a Value, key: &str) -> Option<&'a Value> {
    content.get(key).filter(|value| !value.is_null())
}

impl Retention {
    /// The policy of an event's content; `Null` if the room has no event.
    pub fn from_content(content: &Value) -> Self {
        let Some(max) = set_value(content, "max_lifetime") else {
            return Self::Unlimited;
        };
        let Some(max) = lifetime(max).filter(|max| *max > 0) else {
            return Self::Unusable;
        };
        match set_value(content, "min_lifetime") {
            Some(min) if lifetime(min).is_none_or(|min| min > max) => Self::Unusable,
            _ => Self::Lifetime(max),
        }
    }

    /// The age at which Diddy hides a message of the room, if it does.
    pub fn hide_after(self) -> Option<u64> {
        match self {
            Self::Lifetime(ms) => Some(ms.max(MIN_HIDE_AFTER_MS)),
            Self::Unlimited | Self::Unusable => None,
        }
    }
}

/// Messages sent before this moment have expired at `now_ms`, as Synapse
/// counts it.
pub fn cutoff(now_ms: u64, hide_after: Option<u64>) -> Option<u64> {
    hide_after.map(|age| now_ms.saturating_sub(age))
}

/// Whether a message sent at `sent_ms` is past the [`cutoff`].
pub fn is_expired(sent_ms: u64, cutoff: Option<u64>) -> bool {
    cutoff.is_some_and(|cutoff| sent_ms < cutoff)
}

/// [`is_expired`] for an event as JSON. State events are not messages and
/// never expire.
pub fn event_expired(event: &Value, cutoff: Option<u64>) -> bool {
    event.get("state_key").is_none()
        && event
            .get("origin_server_ts")
            .and_then(Value::as_u64)
            .is_some_and(|sent| is_expired(sent, cutoff))
}

/// Whether a page of history holds only expired messages, so what is older has
/// expired as well and need not be asked for.
pub fn all_expired(sent_ms: impl IntoIterator<Item = u64>, cutoff: Option<u64>) -> bool {
    let mut sent_ms = sent_ms.into_iter().peekable();
    sent_ms.peek().is_some() && sent_ms.all(|sent| is_expired(sent, cutoff))
}

/// Now, for [`cutoff`].
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The content to send so that the room keeps messages for `max`, or without
/// a limit (`None`). Keys other clients added are kept. A `min_lifetime` that
/// does not fit would make the server refuse the event, so it is lowered to
/// `max`, or dropped if it is no number.
///
/// Lifting the limit leaves a `min_lifetime` of 0 behind: Synapse (seen with
/// 1.167) goes on applying the old limit until it restarts after an event with
/// neither key, and a `null` counts as neither.
pub fn content_with_max_lifetime(current: &Value, max: Option<u64>) -> Value {
    let mut content = current.as_object().cloned().unwrap_or_default();
    match max {
        Some(max) => content.insert("max_lifetime".to_owned(), max.into()),
        None => content.remove("max_lifetime"),
    };
    let min = content
        .remove("min_lifetime")
        .and_then(|min| lifetime(&min));
    if let Some(min) = match max {
        Some(max) => min.map(|min| min.min(max)),
        None => min.or(Some(0)),
    } {
        content.insert("min_lifetime".to_owned(), min.into());
    }
    Value::Object(content)
}

/// What the settings offer: no limit, the presets and, among them in order,
/// what the room has now, so that it is shown and not overwritten.
pub fn choices(current: Retention) -> Vec<Retention> {
    let mut lifetimes = PRESETS_MS.to_vec();
    if let Retention::Lifetime(ms) = current
        && let Err(at) = lifetimes.binary_search(&ms)
    {
        lifetimes.insert(at, ms);
    }
    let mut choices = vec![Retention::Unlimited];
    choices.extend(lifetimes.into_iter().map(Retention::Lifetime));
    if current == Retention::Unusable {
        choices.push(Retention::Unusable);
    }
    choices
}

/// A duration in the largest unit that says it exactly: "7 days", "36 hours".
pub fn lifetime_label(ms: u64) -> String {
    // The texts of the `/delete` command, which picks singular or plural itself.
    let (unit, one) = [DAY_MS, HOUR_MS, MINUTE_MS, SECOND_MS, 1]
        .into_iter()
        .find(|unit| ms.is_multiple_of(*unit))
        .map_or((1, ms == 1), |unit| (unit, ms == unit));
    let count = ms / unit;
    match (unit, one) {
        (DAY_MS, true) => t!("{{count}} day", count = count),
        (DAY_MS, false) => t!("{{count}} days", count = count),
        (HOUR_MS, true) => t!("{{count}} hour", count = count),
        (HOUR_MS, false) => t!("{{count}} hours", count = count),
        (MINUTE_MS, true) => t!("{{count}} minute", count = count),
        (MINUTE_MS, false) => t!("{{count}} minutes", count = count),
        (SECOND_MS, true) => t!("{{count}} second", count = count),
        (SECOND_MS, false) => t!("{{count}} seconds", count = count),
        (_, true) => t!("{{count}} millisecond", count = count),
        (_, false) => t!("{{count}} milliseconds", count = count),
    }
}

/// Whether choosing `next` over `current` lets messages expire that do not
/// yet, which a server cannot take back.
pub fn shortens(current: Retention, next: Option<u64>) -> bool {
    match (current, next) {
        (_, None) => false,
        (Retention::Lifetime(current), Some(next)) => next < current,
        (Retention::Unlimited | Retention::Unusable, Some(_)) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn of(content: Value) -> Retention {
        Retention::from_content(&content)
    }

    #[test]
    fn a_room_without_a_maximum_keeps_everything() {
        for content in [
            Value::Null,
            json!({}),
            json!({"max_lifetime": null}),
            json!({"min_lifetime": 86_400_000}),
            json!("nonsense"),
        ] {
            assert_eq!(of(content.clone()), Retention::Unlimited, "{content}");
            assert_eq!(of(content).hide_after(), None);
        }
    }

    #[test]
    fn a_maximum_counts_from_one_millisecond_to_the_largest_integer() {
        for max in [1, 86_400_000, MAX_LIFETIME_MS] {
            let content = json!({"max_lifetime": max});
            assert_eq!(of(content), Retention::Lifetime(max));
        }
        let both = json!({"max_lifetime": 10, "min_lifetime": 10});
        assert_eq!(of(both), Retention::Lifetime(10));
        let null_min = json!({"max_lifetime": 10, "min_lifetime": null});
        assert_eq!(of(null_min), Retention::Lifetime(10));
    }

    #[test]
    fn what_no_client_can_follow_hides_nothing() {
        for content in [
            json!({"max_lifetime": 0}),
            json!({"max_lifetime": -1}),
            json!({"max_lifetime": 1.5}),
            json!({"max_lifetime": 86_400_000.0}),
            json!({"max_lifetime": "86400000"}),
            json!({"max_lifetime": true}),
            json!({"max_lifetime": MAX_LIFETIME_MS + 1}),
            json!({"max_lifetime": u64::MAX}),
            json!({"max_lifetime": 10, "min_lifetime": 11}),
            json!({"max_lifetime": 10, "min_lifetime": "5"}),
            json!({"max_lifetime": 10, "min_lifetime": -5}),
        ] {
            assert_eq!(of(content.clone()), Retention::Unusable, "{content}");
            assert_eq!(of(content).hide_after(), None);
        }
    }

    #[test]
    fn a_very_small_maximum_still_shows_the_last_hour() {
        assert_eq!(Retention::Lifetime(1).hide_after(), Some(MIN_HIDE_AFTER_MS));
        assert_eq!(
            Retention::Lifetime(MIN_HIDE_AFTER_MS + 1).hide_after(),
            Some(MIN_HIDE_AFTER_MS + 1)
        );
        let now = 10 * DAY_MS;
        let cutoff = cutoff(now, Retention::Lifetime(1).hide_after());
        assert!(!is_expired(now - MIN_HIDE_AFTER_MS, cutoff));
        assert!(is_expired(now - MIN_HIDE_AFTER_MS - 1, cutoff));
    }

    #[test]
    fn messages_from_the_future_and_huge_limits_never_expire() {
        let now = 10 * DAY_MS;
        assert!(!is_expired(now + DAY_MS, cutoff(now, Some(HOUR_MS))));
        assert!(!is_expired(0, cutoff(now, Some(MAX_LIFETIME_MS))));
        assert!(!is_expired(u64::MAX, cutoff(now, Some(HOUR_MS))));
        assert!(!is_expired(0, cutoff(now, None)));
    }

    #[test]
    fn a_new_limit_keeps_other_keys_and_a_minimum_that_fits() {
        let current = json!({"max_lifetime": 100, "min_lifetime": 50, "com.example": 1});
        assert_eq!(
            content_with_max_lifetime(&current, Some(200)),
            json!({"max_lifetime": 200, "min_lifetime": 50, "com.example": 1})
        );
        assert_eq!(
            content_with_max_lifetime(&current, Some(20)),
            json!({"max_lifetime": 20, "min_lifetime": 20, "com.example": 1})
        );
        assert_eq!(
            content_with_max_lifetime(&current, None),
            json!({"min_lifetime": 50, "com.example": 1})
        );
        // Never without a key Synapse reads.
        for broken in [
            json!({"max_lifetime": 100}),
            json!({"min_lifetime": "1"}),
            json!({"min_lifetime": null}),
        ] {
            let lifted = content_with_max_lifetime(&broken, None);
            assert_eq!(lifted, json!({"min_lifetime": 0}));
            assert_eq!(Retention::from_content(&lifted), Retention::Unlimited);
        }
        assert_eq!(
            content_with_max_lifetime(&Value::Null, Some(5)),
            json!({"max_lifetime": 5})
        );
    }

    #[test]
    fn what_the_room_has_is_among_the_choices_in_order() {
        use Retention::{Lifetime, Unlimited, Unusable};
        let presets: Vec<_> = PRESETS_MS.into_iter().map(Lifetime).collect();
        let mut plain = vec![Unlimited];
        plain.extend(presets.clone());
        assert_eq!(choices(Unlimited), plain);
        assert_eq!(choices(Lifetime(DAY_MS)), plain);

        let other = choices(Lifetime(3 * DAY_MS));
        assert_eq!(other.len(), plain.len() + 1);
        assert_eq!(other[2], Lifetime(3 * DAY_MS));
        assert_eq!(choices(Lifetime(1))[1], Lifetime(1));
        assert_eq!(choices(Unusable).last(), Some(&Unusable));
    }

    #[test]
    fn lifetimes_are_worded_exactly() {
        assert_eq!(lifetime_label(DAY_MS), "1 day");
        assert_eq!(lifetime_label(365 * DAY_MS), "365 days");
        assert_eq!(lifetime_label(36 * HOUR_MS), "36 hours");
        assert_eq!(lifetime_label(90 * MINUTE_MS), "90 minutes");
        assert_eq!(lifetime_label(SECOND_MS), "1 second");
        assert_eq!(lifetime_label(1500), "1500 milliseconds");
    }

    #[test]
    fn only_a_shorter_limit_is_asked_about() {
        use Retention::{Lifetime, Unlimited, Unusable};
        assert!(shortens(Unlimited, Some(DAY_MS)));
        assert!(shortens(Unusable, Some(DAY_MS)));
        assert!(shortens(Lifetime(2 * DAY_MS), Some(DAY_MS)));
        assert!(!shortens(Lifetime(DAY_MS), Some(DAY_MS)));
        assert!(!shortens(Lifetime(DAY_MS), Some(2 * DAY_MS)));
        assert!(!shortens(Lifetime(DAY_MS), None));
        assert!(!shortens(Unlimited, None));
    }

    #[test]
    fn only_messages_expire_as_json() {
        let message = json!({"type": "m.room.message", "origin_server_ts": 10});
        assert!(event_expired(&message, Some(11)));
        assert!(!event_expired(&message, Some(10)));
        assert!(!event_expired(&message, None));
        let state = json!({"type": "m.room.name", "state_key": "", "origin_server_ts": 10});
        assert!(!event_expired(&state, Some(11)));
        assert!(!event_expired(&json!({}), Some(11)));
    }

    #[test]
    fn a_page_of_expired_messages_ends_a_list() {
        assert!(all_expired([1, 2], Some(3)));
        assert!(!all_expired([1, 3], Some(3)));
        assert!(!all_expired([], Some(3)));
        assert!(!all_expired([1], None));
    }
}
