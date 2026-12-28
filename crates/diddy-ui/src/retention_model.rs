//! Message retention in an open room or thread: which messages have gone by
//! now, which rows have to be drawn again, and when to look at the clock next.
//! What a room's value means is in [`diddy_core::retention`].

use std::time::Duration;

use diddy_core::retention::{cutoff, is_expired};
use diddy_core::{EventItem, ItemKind, ReplyState, TimelineFilter, TimelineItem};

use crate::timeline_model::{is_group_start, is_shown};

/// A timer does not count the time a computer sleeps, so none waits longer
/// than this before the clock is read again.
const MAX_SLEEP: Duration = Duration::from_secs(60);

/// What a look at the clock brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Look {
    /// Rows that look different than before.
    pub changed: Vec<usize>,
    /// In how long the next message goes, if one will.
    pub next: Option<Duration>,
}

/// Moves `filter` to `now_ms`, for a room whose messages are hidden at the age
/// of `hide_after`.
pub fn look(
    items: &[TimelineItem],
    filter: &mut TimelineFilter,
    hide_after: Option<u64>,
    now_ms: u64,
) -> Look {
    let before = *filter;
    filter.expired_before_ms = cutoff(now_ms, hide_after);
    Look {
        changed: changed_rows(items, &before, filter),
        next: next_expiry(items, hide_after, now_ms),
    }
}

/// When the message an event quotes was sent.
fn quoted_ms(event: &EventItem) -> Option<u64> {
    match event.relations.in_reply_to.as_ref()?.state {
        ReplyState::Ready { sent_ms, .. } => Some(sent_ms),
        ReplyState::Loading | ReplyState::Unavailable => None,
    }
}

fn changed_rows(
    items: &[TimelineItem],
    before: &TimelineFilter,
    after: &TimelineFilter,
) -> Vec<usize> {
    if before.expired_before_ms.is_none() && after.expired_before_ms.is_none() {
        return Vec::new();
    }
    let quote_gone = |ix: usize, filter: &TimelineFilter| match &items[ix].kind {
        ItemKind::Event(event) => {
            quoted_ms(event).is_some_and(|sent| is_expired(sent, filter.expired_before_ms))
        }
        _ => false,
    };
    (0..items.len())
        .filter(|&ix| {
            let shown = is_shown(items, ix, after);
            is_shown(items, ix, before) != is_shown(items, ix, after)
                // The header appears or goes with the row above.
                || (shown
                    && is_group_start(items, ix, before) != is_group_start(items, ix, after))
                || (shown && quote_gone(ix, before) != quote_gone(ix, after))
        })
        .collect()
}

/// In how long the first of these messages, or of those they quote, expires.
fn next_expiry(items: &[TimelineItem], hide_after: Option<u64>, now_ms: u64) -> Option<Duration> {
    let hide_after = hide_after?;
    let cutoff = cutoff(now_ms, Some(hide_after));
    let oldest = items
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Event(event) => Some(event),
            _ => None,
        })
        .flat_map(|event| {
            let own = (!event.is_state && event.event_id.is_some()).then_some(event.timestamp_ms);
            [own, quoted_ms(event)]
        })
        .flatten()
        .filter(|sent| !is_expired(*sent, cutoff))
        .min()?;
    // The first millisecond at which it is older than allowed.
    let wait = oldest
        .saturating_add(hide_after)
        .saturating_add(1)
        .saturating_sub(now_ms);
    Some(Duration::from_millis(wait).min(MAX_SLEEP))
}

#[cfg(test)]
pub(crate) mod tests {
    use diddy_core::{
        EventContent, MessageRelations, MessageStyle, ReplyPreview, SendState, UserRef,
    };

    use super::*;

    pub(crate) fn message(id: &str, sent_ms: u64) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            kind: ItemKind::Event(EventItem {
                event_id: Some(format!("${id}")),
                transaction_id: None,
                sender: UserRef {
                    id: "@a:example.org".into(),
                    name: "Alice".into(),
                    avatar_url: None,
                },
                timestamp_ms: sent_ms,
                is_own: false,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Text,
                    body: id.into(),
                    formatted_html: None,
                    edited: false,
                },
                category: Default::default(),
                is_state: false,
                mentions_me: false,
                card: None,
                card_action: false,
                trust: None,
                turns_on_encryption: false,
                encrypted: false,
                relations: MessageRelations::default(),
            }),
        }
    }

    fn virtual_item(id: &str, kind: ItemKind) -> TimelineItem {
        TimelineItem {
            id: id.into(),
            kind,
        }
    }

    #[test]
    fn an_expiring_message_takes_its_divider_and_moves_the_header() {
        let items = [
            virtual_item("day", ItemKind::DateDivider { timestamp_ms: 100 }),
            message("a", 100),
            virtual_item("day2", ItemKind::DateDivider { timestamp_ms: 200 }),
            message("b", 200),
            message("c", 210),
        ];
        let mut filter = TimelineFilter::SHOW_ALL;
        let first = look(&items, &mut filter, Some(1000), 1000);
        assert_eq!(first.changed, Vec::<usize>::new());
        assert_eq!(first.next, Some(Duration::from_millis(101)));

        let later = look(&items, &mut filter, Some(1000), 1101);
        assert_eq!(later.changed, [0, 1]);
        assert_eq!(later.next, Some(Duration::from_millis(100)));

        // `c` now starts the group.
        let later = look(&items, &mut filter, Some(1000), 1201);
        assert_eq!(later.changed, [3, 4]);
        assert!(is_group_start(&items, 4, &filter));

        // Keeping everything again brings all of it back.
        let off = look(&items, &mut filter, None, 1201);
        assert_eq!(off.changed, [0, 1, 3, 4]);
        assert_eq!(off.next, None);
    }

    #[test]
    fn a_quote_expires_before_the_reply_does() {
        let mut reply = message("b", 500);
        if let ItemKind::Event(event) = &mut reply.kind {
            event.relations.in_reply_to = Some(ReplyPreview {
                elsewhere: None,
                event_id: "$a".into(),
                state: ReplyState::Ready {
                    sender: "Bob".into(),
                    sender_id: "@b:example.org".into(),
                    sender_avatar: None,
                    snippet: "hi".into(),
                    sent_ms: 100,
                    trust: None,
                },
            });
        }
        let items = [reply];
        let mut filter = TimelineFilter::SHOW_ALL;
        let first = look(&items, &mut filter, Some(1000), 1000);
        assert_eq!(first.next, Some(Duration::from_millis(101)));
        let later = look(&items, &mut filter, Some(1000), 1101);
        assert_eq!(later.changed, [0]);
        assert_eq!(later.next, Some(Duration::from_millis(400)));
    }

    #[test]
    fn a_divider_of_unread_messages_goes_with_them() {
        let items = [
            message("a", 100),
            virtual_item("unread", ItemKind::ReadMarker),
            message("b", 200),
        ];
        let mut filter = TimelineFilter::SHOW_ALL;
        look(&items, &mut filter, Some(1000), 1150);
        assert!(is_shown(&items, 1, &filter));
        look(&items, &mut filter, Some(1000), 1300);
        assert!(!is_shown(&items, 1, &filter));
    }

    #[test]
    fn a_far_away_expiry_is_looked_for_again_after_a_while() {
        let items = [message("a", 0)];
        let mut filter = TimelineFilter::SHOW_ALL;
        let seen = look(&items, &mut filter, Some(u64::MAX), 1000);
        assert_eq!(seen.next, Some(MAX_SLEEP));
        assert!(is_shown(&items, 0, &filter));
    }
}

#[cfg(test)]
mod spec;
