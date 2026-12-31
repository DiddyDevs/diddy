//! The pictures a viewer's arrows step through, while the timeline it was
//! opened from goes on: pictures arrive, load from history, are deleted or
//! pass the room's retention time.

use diddy_core::{EventItem, MediaContent, MediaKind};

#[cfg(test)]
mod spec;

/// Who sent what a viewer shows, and when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    pub sender: String,
    pub timestamp_ms: u64,
}

/// A message with a file in the timeline a viewer was opened from.
#[derive(Clone, Debug)]
pub struct ViewerEntry {
    pub media: MediaContent,
    pub credit: Credit,
    pub event_id: Option<String>,
    pub item_id: String,
    /// The picture in the message, see [`picture_key`].
    pub key: String,
    /// The message, if one can reply to it.
    pub reply_to: Option<String>,
}

/// Tells a picture from the same upload in another message.
pub fn picture_key(event: &EventItem, media: &MediaContent) -> String {
    let id = event.event_id.as_deref();
    let id = id.or(event.transaction_id.as_deref()).unwrap_or("local");
    format!("{id}:{}", media.source.uri())
}

impl ViewerEntry {
    /// The same message: the same upload can be in several.
    fn is(&self, other: &Self) -> bool {
        // The timeline item survives confirmation even when the upload URI
        // changes. Once confirmed, only the event ID survives a timeline rebuild.
        match (&self.event_id, &other.event_id) {
            (Some(a), Some(b)) => a == b,
            _ => self.item_id == other.item_id,
        }
    }
}

/// The message `open` came from. The same upload can be in several messages:
/// the one that matches in everything counts, and of those the newest.
fn entry_of(entries: &[ViewerEntry], open: &MediaContent) -> Option<usize> {
    entries
        .iter()
        .rposition(|entry| entry.media == *open)
        .or_else(|| {
            entries
                .iter()
                .rposition(|entry| entry.media.source == open.source)
        })
}

/// The one of `entries` that `open` is.
pub fn find<'a>(entries: &'a [ViewerEntry], open: &MediaContent) -> Option<&'a ViewerEntry> {
    entry_of(entries, open).map(|at| &entries[at])
}

/// Who sent `open`, if it is one of `entries`.
pub fn credit_of(entries: &[ViewerEntry], open: &MediaContent) -> Option<Credit> {
    find(entries, open).map(|entry| entry.credit.clone())
}

/// Whether the arrows stop at a picture: not one hidden behind a spoiler.
fn steppable(entry: &ViewerEntry) -> bool {
    entry.media.kind == MediaKind::Image && entry.media.spoiler.is_none()
}

#[derive(Clone, Debug, Default)]
pub struct Gallery {
    /// Oldest first, the shown one among them.
    pictures: Vec<ViewerEntry>,
    at: usize,
    /// The shown picture left the timeline: it stays on screen until one
    /// steps off it or closes the viewer.
    gone: bool,
}

impl Gallery {
    /// The pictures around `open`. A video or a file that is not there has no
    /// neighbours.
    pub fn open(entries: Vec<ViewerEntry>, open: &MediaContent) -> Self {
        let Some(shown) = entry_of(&entries, open).filter(|_| open.kind == MediaKind::Image) else {
            return Self::default();
        };
        let shown = entries[shown].clone();
        let pictures: Vec<ViewerEntry> = entries
            .into_iter()
            .filter(|entry| entry.is(&shown) || steppable(entry))
            .collect();
        let at = pictures.iter().position(|entry| entry.is(&shown));
        Self {
            at: at.unwrap_or(0),
            pictures,
            gone: false,
        }
    }

    /// The timeline shows these files now.
    pub fn loaded(&mut self, entries: Vec<ViewerEntry>) {
        if self.pictures.is_empty() {
            return;
        }
        let shown = self.pictures[self.at].clone();
        let mut pictures: Vec<ViewerEntry> = entries
            .into_iter()
            .filter(|entry| entry.is(&shown) || steppable(entry))
            .collect();
        let found = pictures.iter().position(|entry| entry.is(&shown));
        self.gone = found.is_none();
        self.at = found.unwrap_or_else(|| {
            // Where it was in time, so that the arrows go on from there.
            // Keep a surviving successor on the right even for tied timestamps.
            let successors = &self.pictures[self.at + 1..];
            let at = pictures
                .iter()
                .position(|entry| {
                    entry.credit.timestamp_ms > shown.credit.timestamp_ms
                        || (entry.credit.timestamp_ms == shown.credit.timestamp_ms
                            && successors.iter().any(|next| next.is(entry)))
                })
                .unwrap_or(pictures.len());
            pictures.insert(at, shown);
            at
        });
        self.pictures = pictures;
    }

    /// Whether there is a picture on that side, without going around at the
    /// ends.
    pub fn can_step(&self, forward: bool) -> bool {
        if forward {
            self.at + 1 < self.pictures.len()
        } else {
            self.at > 0
        }
    }

    /// The picture that many further on, or back.
    pub fn beside(&self, by: isize) -> Option<&ViewerEntry> {
        self.pictures.get(self.at.checked_add_signed(by)?)
    }

    /// Moves one picture on and returns it.
    pub fn step(&mut self, forward: bool) -> Option<ViewerEntry> {
        if !self.can_step(forward) {
            return None;
        }
        let mut next = if forward { self.at + 1 } else { self.at - 1 };
        // There is no way back to one that left the timeline.
        if std::mem::take(&mut self.gone) {
            self.pictures.remove(self.at);
            if forward {
                next -= 1;
            }
        }
        self.at = next;
        self.pictures.get(next).cloned()
    }

    /// Which picture of how many is shown.
    pub fn position(&self) -> Option<(usize, usize)> {
        self.pictures
            .get(self.at)
            .map(|_| (self.at, self.pictures.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::spec::entry;
    use super::*;

    #[test]
    fn a_rename_refreshes_the_shown_message_in_place() {
        let mut shown = entry("a", 1, MediaKind::Image, false);
        let mut gallery = Gallery::open(vec![shown.clone()], &shown.media);
        shown.credit.sender = "Renamed".into();
        shown.item_id = "rebuilt".into();
        gallery.loaded(vec![shown]);
        assert_eq!(gallery.position(), Some((0, 1)));
        assert_eq!(gallery.beside(0).unwrap().credit.sender, "Renamed");
    }

    #[test]
    fn identical_posts_stay_separate_even_when_one_is_deleted() {
        let first = entry("a", 1, MediaKind::Image, false);
        let mut second = entry("b", 1, MediaKind::Image, false);
        second.media = first.media.clone();
        second.credit = first.credit.clone();
        let entries = vec![first.clone(), second.clone()];
        let mut gallery = Gallery::open(entries.clone(), &first.media);
        assert_eq!(gallery.position(), Some((1, 2)));
        assert_eq!(gallery.step(false).unwrap().key, "a");
        gallery.loaded(entries);
        assert_eq!(gallery.position(), Some((0, 2)));
        gallery.loaded(vec![second]);
        assert_eq!(gallery.beside(0).unwrap().key, "a");
        assert_eq!(gallery.step(true).unwrap().key, "b");
        assert!(!gallery.can_step(false));
    }

    #[test]
    fn confirmation_follows_the_local_item_then_the_event() {
        let mut local = entry("local", 1, MediaKind::Image, false);
        local.event_id = None;
        let mut gallery = Gallery::open(vec![local.clone()], &local.media);
        let mut sent = entry("sent", 2, MediaKind::Image, false);
        sent.item_id = local.item_id;
        gallery.loaded(vec![sent.clone()]);
        assert_eq!(gallery.position(), Some((0, 1)));
        assert_eq!(gallery.beside(0).unwrap().key, "sent");
        sent.item_id = "new".into();
        gallery.loaded(vec![sent]);
        assert_eq!(gallery.position(), Some((0, 1)));
    }

    #[test]
    fn the_arrows_stop_at_pictures_only() {
        let entries = vec![
            entry("a", 1, MediaKind::Image, false),
            entry("video", 2, MediaKind::Video, false),
            entry("hidden", 3, MediaKind::Image, true),
            entry("b", 4, MediaKind::Image, false),
        ];
        let position =
            |open: usize| Gallery::open(entries.clone(), &entries[open].media).position();
        assert_eq!(position(3), Some((1, 2)));
        // The spoiler one was just revealed by opening it.
        assert_eq!(position(2), Some((1, 3)));
        assert_eq!(position(1), None);
    }

    #[test]
    fn the_pictures_beside_the_shown_one_end_with_the_gallery() {
        let entries: Vec<_> = ["a", "b", "c", "d"]
            .into_iter()
            .zip(1..)
            .map(|(name, at)| entry(name, at, MediaKind::Image, false))
            .collect();
        let gallery = Gallery::open(entries.clone(), &entries[1].media);
        let beside = |by| gallery.beside(by).map(|entry| entry.key.as_str());
        assert_eq!(
            [-2, -1, 1, 2, 3].map(beside),
            [None, Some("a"), Some("c"), Some("d"), None]
        );
    }

    #[test]
    fn a_file_that_was_posted_twice_is_credited_to_the_one_opened() {
        let first = entry("a", 1, MediaKind::Image, false);
        // The same upload again, as another file.
        let mut second = entry("a", 2, MediaKind::File, false);
        second.media.filename = "a.pdf".into();
        let at = |open: &MediaContent| {
            credit_of(&[first.clone(), second.clone()], open).map(|c| c.timestamp_ms)
        };
        assert_eq!(at(&first.media), Some(1));
        assert_eq!(at(&second.media), Some(2));
        // Nothing to tell them apart by: the newest.
        let mut unknown = first.media.clone();
        unknown.filename = "other".into();
        assert_eq!(at(&unknown), Some(2));
    }
}
