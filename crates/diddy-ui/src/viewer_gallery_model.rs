//! The pictures a viewer's arrows step through, while the timeline it was
//! opened from goes on: pictures arrive, load from history, are deleted or
//! pass the room's retention time.

use diddy_core::{EventItem, MediaContent, MediaKind, MediaPreview};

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
        self.media.source == other.media.source && self.credit == other.credit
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

/// The pictures that are loaded before one steps to them, the nearest first.
pub const AHEAD: [isize; 4] = [1, -1, 2, -2];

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
            let at = pictures
                .iter()
                .take_while(|entry| entry.credit.timestamp_ms <= shown.credit.timestamp_ms)
                .count();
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

    /// The previews to load [`AHEAD`] on a computer. None while there is nothing
    /// to see of the shown picture (`shows` is false), which comes first, and none
    /// if the user keeps media from loading by itself (`auto_load` off).
    pub fn ahead(&self, shows: bool, auto_load: bool) -> impl Iterator<Item = &MediaPreview> {
        let ahead = AHEAD.into_iter().filter(move |_| shows && auto_load);
        ahead.filter_map(move |by| self.beside(by)?.media.preview.as_ref())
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
    fn two_pictures_on_both_sides_are_loaded_ahead_once_one_is_seen() {
        let entries: Vec<_> = (0..6)
            .map(|at| {
                let mut entry = entry(&at.to_string(), at, MediaKind::Image, false);
                // One without a preview is left out.
                entry.media.preview = (at != 4).then(|| MediaPreview {
                    source: entry.media.source.clone(),
                    format: diddy_core::FetchFormat::File,
                    heic_fallback: false,
                });
                entry
            })
            .collect();
        for (open, shows, auto_load, expected) in [
            (2, true, true, vec!["mxc://x/3", "mxc://x/1", "mxc://x/0"]),
            (0, true, true, vec!["mxc://x/1", "mxc://x/2"]),
            (2, false, true, vec![]),
            (2, true, false, vec![]),
        ] {
            let gallery = Gallery::open(entries.clone(), &entries[open].media);
            let ahead = gallery.ahead(shows, auto_load);
            let ahead: Vec<_> = ahead.map(|preview| preview.source.uri()).collect();
            assert_eq!(ahead, expected, "{open} {shows} {auto_load}");
        }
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
