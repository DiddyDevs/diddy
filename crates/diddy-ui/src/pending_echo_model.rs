//! When a message that is on its way to the server looks pending.
//!
//! A sent message shows up at once as a local echo and is confirmed by the
//! answer of `/send`, which takes one round trip to the homeserver: a few
//! hundred milliseconds on a working connection. Greying it for that long made
//! every message flash. It only looks pending when the server has not
//! answered after a short grace period, which means something is wrong or
//! slow (a big upload, a bad connection). The previous client does not tell a
//! local echo apart at all.

use std::time::Duration;

use diddy_core::{EventItem, ItemKind, SendState, TimelineItem};

/// How long an unconfirmed local echo looks like any other message.
pub const PENDING_GRACE: Duration = Duration::from_millis(1500);

/// A little after the grace period, so the timer never fires just before the
/// rule flips and finds nothing to change.
const TIMER_SLACK: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EchoLook {
    /// Like a message the server has: confirmed, or not yet late.
    Normal,
    /// Still unconfirmed after [`PENDING_GRACE`]: greyed out.
    Pending,
    /// The send failed. Always shown, whatever the age: the row says so and
    /// offers "Retry" and "Discard".
    Failed,
}

/// How a local echo that has waited `age` for the server looks.
pub fn echo_look(state: &SendState, age: Duration) -> EchoLook {
    match state {
        SendState::Sent => EchoLook::Normal,
        SendState::Sending if age < PENDING_GRACE => EchoLook::Normal,
        SendState::Sending => EchoLook::Pending,
        SendState::Failed { .. } => EchoLook::Failed,
    }
}

/// How long a local echo of age `age` stays normal, or `None` when its look
/// cannot change with time any more.
pub fn turns_pending_in(state: &SendState, age: Duration) -> Option<Duration> {
    (*state == SendState::Sending && age < PENDING_GRACE).then(|| PENDING_GRACE - age + TIMER_SLACK)
}

/// The time since a local echo was made. Its timestamp is the local clock at
/// that moment; a clock that went back counts as zero.
pub fn echo_age(timestamp_ms: u64, now_ms: u64) -> Duration {
    Duration::from_millis(now_ms.saturating_sub(timestamp_ms))
}

/// When the screen needs to be drawn again for `items` because an echo turns
/// pending, or `None` if none will.
pub fn next_look_change(items: &[TimelineItem], now_ms: u64) -> Option<Duration> {
    items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Event(event) => {
                turns_pending_in(&event.send_state, echo_age(event.timestamp_ms, now_ms))
            }
            _ => None,
        })
        .min()
}

/// How `event` looks right now.
pub fn event_look(event: &EventItem) -> EchoLook {
    echo_look(&event.send_state, echo_age(event.timestamp_ms, now_ms()))
}

/// Milliseconds since the Unix epoch, the unit of an event's timestamp.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use diddy_core::{EventContent, MessageRelations, MessageStyle, UserRef};

    const fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn failed() -> SendState {
        SendState::Failed {
            error: "no connection".into(),
        }
    }

    #[test]
    fn a_fresh_local_echo_looks_like_any_message() {
        assert_eq!(echo_look(&SendState::Sending, ms(0)), EchoLook::Normal);
        assert_eq!(echo_look(&SendState::Sending, ms(900)), EchoLook::Normal);
    }

    #[test]
    fn an_echo_the_server_does_not_confirm_in_time_turns_pending() {
        let late = PENDING_GRACE;
        assert_eq!(
            echo_look(&SendState::Sending, late - ms(1)),
            EchoLook::Normal
        );
        assert_eq!(echo_look(&SendState::Sending, late), EchoLook::Pending);
        assert_eq!(
            echo_look(&SendState::Sending, Duration::from_secs(60)),
            EchoLook::Pending
        );
    }

    #[test]
    fn a_confirmed_message_is_normal_at_any_age() {
        assert_eq!(echo_look(&SendState::Sent, ms(0)), EchoLook::Normal);
        assert_eq!(
            echo_look(&SendState::Sent, Duration::from_secs(3600)),
            EchoLook::Normal
        );
    }

    #[test]
    fn a_failed_send_shows_at_once() {
        assert_eq!(echo_look(&failed(), ms(0)), EchoLook::Failed);
        assert_eq!(
            echo_look(&failed(), Duration::from_secs(3600)),
            EchoLook::Failed
        );
    }

    #[test]
    fn the_timer_waits_for_the_rest_of_the_grace_period() {
        assert_eq!(
            turns_pending_in(&SendState::Sending, ms(0)),
            Some(PENDING_GRACE + TIMER_SLACK)
        );
        assert_eq!(
            turns_pending_in(&SendState::Sending, ms(1000)),
            Some(PENDING_GRACE - ms(1000) + TIMER_SLACK)
        );
    }

    #[test]
    fn nothing_is_left_to_wait_for_once_the_look_is_final() {
        assert_eq!(turns_pending_in(&SendState::Sending, PENDING_GRACE), None);
        assert_eq!(turns_pending_in(&SendState::Sent, ms(0)), None);
        assert_eq!(turns_pending_in(&failed(), ms(0)), None);
    }

    #[test]
    fn the_timer_fires_after_the_look_has_flipped() {
        for age in [0, 1, 700, 1499] {
            let wait = turns_pending_in(&SendState::Sending, ms(age)).unwrap();
            assert_eq!(
                echo_look(&SendState::Sending, ms(age) + wait),
                EchoLook::Pending
            );
        }
    }

    #[test]
    fn age_is_the_time_since_the_timestamp_and_never_negative() {
        assert_eq!(echo_age(1_000, 1_400), ms(400));
        assert_eq!(echo_age(5_000, 1_000), ms(0));
    }

    fn item(timestamp_ms: u64, send_state: SendState) -> TimelineItem {
        TimelineItem {
            id: format!("{timestamp_ms}"),
            kind: ItemKind::Event(EventItem {
                event_id: None,
                transaction_id: Some("txn".into()),
                sender: UserRef {
                    id: "@a:example.org".into(),
                    name: "Alice".into(),
                    avatar_url: None,
                },
                timestamp_ms,
                is_own: true,
                send_state,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Text,
                    body: "hi".into(),
                    formatted_html: None,
                    edited: false,
                },
                category: Default::default(),
                mentions_me: false,
                card: None,
                card_action: false,
                relations: MessageRelations::default(),
            }),
        }
    }

    #[test]
    fn the_screen_is_redrawn_when_the_first_echo_turns_pending() {
        let now = 10_000;
        let items = [
            item(now - 1_000, SendState::Sending),
            item(now - 100, SendState::Sending),
            item(now - 5_000, SendState::Sending),
            item(now - 50, SendState::Sent),
            item(now, failed()),
        ];
        assert_eq!(
            next_look_change(&items, now),
            Some(PENDING_GRACE - ms(1_000) + TIMER_SLACK)
        );
        assert_eq!(next_look_change(&items[2..], now), None);
        assert_eq!(next_look_change(&[], now), None);
    }

    #[test]
    fn rows_that_are_not_events_have_no_look() {
        let items = [TimelineItem {
            id: "start".into(),
            kind: ItemKind::TimelineStart,
        }];
        assert_eq!(next_look_change(&items, 1), None);
    }
}
