//! How many messages came in below the part of the room one is reading, for
//! the "Jump to Latest" pill.

use diddy_core::{EventContent, ItemKind, TimelineFilter, TimelineItem};

use crate::timeline_model::latest_event_id;

#[cfg(test)]
mod spec;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unseen {
    /// The newest message when the end of the room was last on screen.
    seen: Option<String>,
    count: usize,
}

impl Unseen {
    pub fn count(&self) -> usize {
        self.count
    }

    /// Looks at the messages again after they changed or were scrolled.
    pub fn look(&mut self, items: &[TimelineItem], at_bottom: bool, filter: &TimelineFilter) {
        if at_bottom {
            let latest = latest_event_id(items);
            if self.seen.as_deref() != latest {
                self.seen = latest.map(str::to_owned);
            }
            self.count = 0;
            return;
        }
        if self.seen.is_none() {
            // Opened further up: what is there already is not new.
            self.seen = latest_event_id(items).map(str::to_owned);
        }
        let Some(seen) = &self.seen else {
            return;
        };
        let mut count = 0;
        for item in items.iter().rev() {
            let ItemKind::Event(event) = &item.kind else {
                continue;
            };
            if event.event_id.as_ref() == Some(seen) {
                self.count = count;
                return;
            }
            let message = !event.is_own && !matches!(event.content, EventContent::State(_));
            count += usize::from(message && filter.shows(event));
        }
        // The message is not loaded any more: what was counted stays.
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// What the pill says.
pub fn latest_label(count: usize) -> String {
    match count {
        0 => diddy_i18n::t!("Jump to Latest").to_owned(),
        count => diddy_i18n::tn!("{{count}} new message", "{{count}} new messages", count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pill_counts_new_messages() {
        assert_eq!(latest_label(0), "Jump to Latest");
        assert_eq!(latest_label(1), "1 new message");
        assert_eq!(latest_label(12), "12 new messages");
    }
}
