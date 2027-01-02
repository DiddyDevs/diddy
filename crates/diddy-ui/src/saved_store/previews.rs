//! The saved messages themselves, kept between visits of the Saved page: what
//! is cached, what is asked for next and which answers still count.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use diddy_core::MessagePreview;

#[cfg(test)]
mod spec;

/// How many messages are asked for at a time.
const LIMIT: usize = 8;

/// What shows for a message that could not be asked for and was never seen.
const UNSEEN: &MessagePreview = &MessagePreview::Gone;

/// Room and event id.
pub type Key = (String, String);

#[derive(Clone, Debug, Default)]
pub struct Previews<const AT_ONCE: usize = LIMIT> {
    /// Bumped by [`Previews::clear`], so an answer for another account is
    /// dropped.
    epoch: u64,
    cache: BTreeMap<Key, MessagePreview>,
    /// Asked for in vain, with nothing cached to show instead.
    failed: BTreeSet<Key>,
    /// Listed messages queued or asked for in this visit.
    asked: BTreeSet<Key>,
    queue: VecDeque<Key>,
    running: BTreeSet<Key>,
}

impl<const AT_ONCE: usize> Previews<AT_ONCE> {
    /// Forgets everything, for another account.
    pub fn clear(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            ..Self::default()
        };
    }

    /// The page is opened: every message is asked for again, as it may have
    /// been deleted or have expired. What is cached shows until then.
    pub fn visit(&mut self) {
        self.asked.clear();
        self.queue.clear();
        self.failed.clear();
    }

    /// The saved list as it is now, newest first. Forgets what is no longer on
    /// it and queues what this visit has not asked for.
    pub fn list(&mut self, keys: impl IntoIterator<Item = Key>) {
        let keys: Vec<Key> = keys.into_iter().collect();
        let listed: BTreeSet<&Key> = keys.iter().collect();
        self.cache.retain(|key, _| listed.contains(key));
        self.failed.retain(|key| listed.contains(key));
        self.asked.retain(|key| listed.contains(key));
        self.queue.retain(|key| listed.contains(key));
        for key in keys {
            if self.asked.insert(key.clone()) {
                self.queue.push_back(key);
            }
        }
    }

    /// The next message to ask for, with the ticket for [`Previews::answer`];
    /// `None` while enough are on their way.
    pub fn start(&mut self) -> Option<(u64, Key)> {
        if self.running.len() >= AT_ONCE {
            return None;
        }
        let idle = |key: &Key| !self.running.contains(key);
        // One that shows nothing yet goes before one that is only checked.
        let index = self
            .queue
            .iter()
            .position(|key| idle(key) && !self.cache.contains_key(key))
            .or_else(|| self.queue.iter().position(idle))?;
        let key = self.queue.remove(index)?;
        self.running.insert(key.clone());
        Some((self.epoch, key))
    }

    /// Takes an answer, `None` if asking failed, which keeps what is cached.
    /// Says whether a row shows something else now.
    pub fn answer(&mut self, epoch: u64, key: &Key, preview: Option<MessagePreview>) -> bool {
        if epoch != self.epoch {
            return false;
        }
        self.running.remove(key);
        if !self.asked.contains(key) {
            return false;
        }
        match preview {
            Some(preview) => {
                self.failed.remove(key);
                let changed = self.cache.get(key) != Some(&preview);
                self.cache.insert(key.clone(), preview);
                changed
            }
            None => !self.cache.contains_key(key) && self.failed.insert(key.clone()),
        }
    }

    /// What to show for a message; `None` while nothing is known.
    pub fn get(&self, key: &Key) -> Option<&MessagePreview> {
        self.cache
            .get(key)
            .or_else(|| self.failed.contains(key).then_some(UNSEEN))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: usize) -> Key {
        ("!room".into(), format!("${id}"))
    }

    fn started<const AT_ONCE: usize>(previews: &mut Previews<AT_ONCE>) -> Vec<(u64, Key)> {
        std::iter::from_fn(|| previews.start()).collect()
    }

    #[test]
    fn asks_for_eight_at_a_time_newest_first() {
        let mut previews: Previews = Previews::default();
        previews.list((0..20).map(key));
        let first = started(&mut previews);
        assert_eq!(
            first.iter().map(|(_, key)| key.clone()).collect::<Vec<_>>(),
            (0..8).map(key).collect::<Vec<_>>()
        );
        let (ticket, done) = first[0].clone();
        assert!(previews.answer(ticket, &done, Some(MessagePreview::Expired)));
        assert_eq!(started(&mut previews), [(ticket, key(8))]);
    }

    #[test]
    fn a_second_visit_shows_the_cache_and_checks_it_again() {
        let mut previews: Previews = Previews::default();
        previews.list([key(0)]);
        let (ticket, _) = previews.start().unwrap();
        previews.answer(ticket, &key(0), Some(MessagePreview::Expired));

        previews.visit();
        // Saved on another device since: asked for before the cached one.
        previews.list([key(0), key(1)]);
        assert_eq!(previews.get(&key(0)), Some(&MessagePreview::Expired));
        assert_eq!(started(&mut previews), [(ticket, key(1)), (ticket, key(0))]);
        assert!(!previews.answer(ticket, &key(0), Some(MessagePreview::Expired)));
        previews.visit();
        previews.list([key(0)]);
        previews.start().unwrap();
        assert!(previews.answer(ticket, &key(0), Some(MessagePreview::Gone)));
        assert_eq!(previews.get(&key(0)), Some(&MessagePreview::Gone));
    }

    #[test]
    fn a_failure_keeps_the_cache_and_is_asked_again() {
        let mut previews: Previews = Previews::default();
        previews.list([key(0), key(1)]);
        let (ticket, _) = previews.start().unwrap();
        previews.start().unwrap();
        previews.answer(ticket, &key(0), Some(MessagePreview::Expired));
        assert!(previews.answer(ticket, &key(1), None));
        assert_eq!(previews.get(&key(1)), Some(&MessagePreview::Gone));

        previews.visit();
        previews.list([key(0), key(1)]);
        assert_eq!(previews.get(&key(1)), None);
        assert_eq!(started(&mut previews).len(), 2);
        assert!(!previews.answer(ticket, &key(0), None));
        assert_eq!(previews.get(&key(0)), Some(&MessagePreview::Expired));
    }

    #[test]
    fn removed_messages_and_other_accounts_are_forgotten() {
        let mut previews: Previews = Previews::default();
        previews.list([key(0), key(1)]);
        let (ticket, _) = previews.start().unwrap();
        previews.start().unwrap();
        previews.answer(ticket, &key(0), Some(MessagePreview::Expired));
        previews.list([key(1)]);
        assert_eq!(previews.get(&key(0)), None);

        previews.clear();
        previews.list([key(1)]);
        assert!(!previews.answer(ticket, &key(1), Some(MessagePreview::Expired)));
        assert_eq!(previews.get(&key(1)), None);
    }
}
