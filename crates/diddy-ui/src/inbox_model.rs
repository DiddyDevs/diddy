//! The rules of the inbox pages (Notifications, Invites, Saved) as plain data
//! and functions, so they can be tested without GPUI.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::ops::Range;
use std::sync::LazyLock;
use std::time::Duration;

use aho_corasick::AhoCorasick;
use diddy_core::{
    InboxNotification, InviteDetails, InviteKind, InviteSummary, NotificationFeed, RoomSummary,
};

// --- Notifications ----------------------------------------------------------

/// Where a paged list stands.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FeedStatus {
    #[default]
    Loading,
    /// There is another page to ask for.
    More,
    End,
    Failed(String),
}

/// A page to ask for, and the number to hand its answer back with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedRequest {
    pub generation: u64,
    pub from: Option<String>,
    pub only_highlight: bool,
    /// The first page again, for [`NotificationList::apply_refresh`].
    pub refresh: bool,
}

/// Notifications of one room in a row, under one header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationGroup {
    pub room_id: String,
    pub room_name: String,
    /// Indices into [`NotificationList::items`].
    pub items: Range<usize>,
    /// One of them is not read yet: "Mark as Read" is offered.
    pub unread: bool,
}

/// One row of the Notifications list. A room's card is a row for each of its messages, so that
/// only what is on screen is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FeedRow {
    /// What is above the first room.
    Top,
    /// The room's name and "Mark as Read", above its card.
    Header(NotificationGroup),
    Message {
        /// Index into [`NotificationList::items`].
        index: usize,
        /// The top of its card.
        first: bool,
        /// The bottom of its card.
        last: bool,
    },
    /// What [`NotificationList::status`] says: loading, nothing there or an error.
    End,
}

/// A server that keeps answering with nothing new is not asked forever.
const MAX_EMPTY_PAGES: u32 = 5;

/// The notifications loaded so far, with the "Highlighted" filter.
#[derive(Clone, Debug, Default)]
pub struct NotificationList {
    items: Vec<InboxNotification>,
    /// The events of `items`. Sorted, as the spec compares states as text.
    seen: BTreeSet<String>,
    only_highlight: bool,
    next: Option<String>,
    status: FeedStatus,
    empty_pages: u32,
    generation: u64,
    /// The first page has arrived, so there is something to keep current.
    loaded: bool,
    /// The first page has been asked for again. Apart from `status`, as paging goes on meanwhile.
    refreshing: bool,
    /// A change came while no refresh could be sent.
    again: bool,
    /// The first page as last refreshed, while what is new on it is not shown.
    held: Option<NotificationFeed>,
}

impl NotificationList {
    pub fn items(&self) -> &[InboxNotification] {
        &self.items
    }

    pub fn status(&self) -> &FeedStatus {
        &self.status
    }

    pub fn only_highlight(&self) -> bool {
        self.only_highlight
    }

    /// Starts over, with the filter: all notifications or the highlighted
    /// (mentions and keywords) only.
    pub fn reload(&mut self, only_highlight: bool) -> FeedRequest {
        self.items.clear();
        self.seen.clear();
        self.next = None;
        self.empty_pages = 0;
        self.only_highlight = only_highlight;
        self.generation += 1;
        self.loaded = false;
        self.refreshing = false;
        self.again = false;
        self.held = None;
        self.request()
    }

    pub fn load_more(&mut self) -> Option<FeedRequest> {
        (self.status == FeedStatus::More).then(|| self.request())
    }

    pub fn retry(&mut self) -> Option<FeedRequest> {
        matches!(self.status, FeedStatus::Failed(_)).then(|| self.request())
    }

    /// Whether the first page has arrived; before that there is nothing to refresh.
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// Asks for the first page again, without clearing anything. While one is on its way, or
    /// before the first page has arrived, [`Self::wants_refresh`] remembers it for later.
    pub fn refresh(&mut self) -> Option<FeedRequest> {
        if self.refreshing || !self.loaded {
            self.again = true;
            return None;
        }
        self.again = false;
        self.refreshing = true;
        Some(FeedRequest {
            generation: self.generation,
            from: None,
            only_highlight: self.only_highlight,
            refresh: true,
        })
    }

    /// Whether [`Self::refresh`] was turned down and would be answered now.
    pub fn wants_refresh(&self) -> bool {
        self.again && self.loaded && !self.refreshing
    }

    /// Takes the answer to a refresh. What is read now is marked read at once. What is new
    /// shows at once with the list `at_top`, and waits otherwise, so that nothing moves under
    /// the reader. Returns whether anything may have changed.
    pub fn apply_refresh(
        &mut self,
        generation: u64,
        result: Result<NotificationFeed, String>,
        at_top: bool,
    ) -> bool {
        if generation != self.generation || !self.refreshing {
            return false;
        }
        self.refreshing = false;
        // The list stays as it is; the next change asks again.
        let Ok(mut page) = result else {
            return false;
        };
        keep_read(&mut self.items, &page.notifications);
        if let Some(held) = &self.held {
            keep_read(&mut page.notifications, &held.notifications);
        }
        let new = page
            .notifications
            .iter()
            .any(|item| !self.seen.contains(&item.event_id));
        self.held = new.then_some(page);
        if at_top {
            self.show_waiting();
        }
        true
    }

    /// How many new notifications wait to be shown.
    pub fn waiting(&self) -> usize {
        self.held.as_ref().map_or(0, |page| {
            page.notifications
                .iter()
                .filter(|item| !self.seen.contains(&item.event_id))
                .count()
        })
    }

    /// Puts what waits into the list. A page with nothing of the list on it is more than a page
    /// ahead, with an unknown number of notifications in between: it takes the list's place.
    pub fn show_waiting(&mut self) {
        let Some(page) = self.held.take() else {
            return;
        };
        let apart = !page.notifications.is_empty()
            && !page
                .notifications
                .iter()
                .any(|item| self.seen.contains(&item.event_id));
        if apart {
            // A page still on its way belongs to the old list.
            self.generation = self.generation.wrapping_add(1);
            self.again |= self.refreshing;
            self.refreshing = false;
            self.items.clear();
            self.seen.clear();
            self.next = None;
            self.empty_pages = 0;
            self.status = FeedStatus::Loading;
            self.apply(self.generation, Ok(page));
            return;
        }
        // Each new one goes where the server has it: after the known one before it.
        let mut at = 0;
        for new in page.notifications {
            if self.seen.insert(new.event_id.clone()) {
                self.items.insert(at, new);
                at += 1;
            } else if let Some(known) = self
                .items
                .iter()
                .position(|item| item.event_id == new.event_id)
            {
                at = known + 1;
            }
        }
    }

    fn request(&mut self) -> FeedRequest {
        self.status = FeedStatus::Loading;
        FeedRequest {
            generation: self.generation,
            from: self.next.clone(),
            only_highlight: self.only_highlight,
            refresh: false,
        }
    }

    /// Takes the answer to a request. Returns whether it was still wanted.
    pub fn apply(&mut self, generation: u64, result: Result<NotificationFeed, String>) -> bool {
        if generation != self.generation || self.status != FeedStatus::Loading {
            return false;
        }
        let feed = match result {
            Ok(feed) => feed,
            Err(error) => {
                self.status = FeedStatus::Failed(error);
                return true;
            }
        };
        self.loaded = true;
        let before = self.items.len();
        for item in feed.notifications {
            if self.seen.insert(item.event_id.clone()) {
                self.items.push(item);
            }
        }
        self.empty_pages = if self.items.len() == before {
            self.empty_pages + 1
        } else {
            0
        };
        let stuck = feed.next_token == self.next || self.empty_pages >= MAX_EMPTY_PAGES;
        self.status = match feed.next_token {
            Some(next) if !stuck => {
                self.next = Some(next);
                FeedStatus::More
            }
            _ => FeedStatus::End,
        };
        true
    }

    /// Whether to ask for the next page by itself: a page with nothing new
    /// leaves nothing to scroll to.
    pub fn wants_more_now(&self) -> bool {
        self.status == FeedStatus::More && self.empty_pages > 0
    }

    /// After "Mark as Read": the room's notifications count as read.
    pub fn mark_room_read(&mut self, room_id: &str) {
        let held = self
            .held
            .iter_mut()
            .flat_map(|page| page.notifications.iter_mut());
        for item in self
            .items
            .iter_mut()
            .chain(held)
            .filter(|item| item.room_id == room_id)
        {
            item.is_read = true;
        }
    }

    pub fn groups(&self) -> Vec<NotificationGroup> {
        let mut groups: Vec<NotificationGroup> = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            match groups.last_mut() {
                Some(group) if group.room_id == item.room_id => {
                    group.items.end = index + 1;
                    group.unread |= !item.is_read;
                }
                _ => groups.push(NotificationGroup {
                    room_id: item.room_id.clone(),
                    room_name: item.room_name.clone(),
                    items: index..index + 1,
                    unread: !item.is_read,
                }),
            }
        }
        groups
    }

    /// The rows of the list, top to bottom, and for each what tells it apart after a change,
    /// so that the list keeps its place.
    pub fn rows(&self) -> (Vec<String>, Vec<FeedRow>) {
        let mut keys = vec!["top".to_owned()];
        let mut rows = vec![FeedRow::Top];
        for group in self.groups() {
            let items = group.items.clone();
            keys.push(format!("room {}", self.items[items.start].event_id));
            rows.push(FeedRow::Header(group));
            for index in items.clone() {
                keys.push(format!("message {}", self.items[index].event_id));
                rows.push(FeedRow::Message {
                    index,
                    first: index == items.start,
                    last: index + 1 == items.end,
                });
            }
        }
        // Another row after each page: a list scrolled to it shows what came, instead of
        // staying with the end and asking for page after page.
        let last = self.items.last().map_or("", |item| item.event_id.as_str());
        keys.push(format!("end {last}"));
        rows.push(FeedRow::End);
        (keys, rows)
    }
}

/// Marks as read what `newer` has as read. Never back to unread: the server may still be behind
/// "Mark as Read".
fn keep_read(items: &mut [InboxNotification], newer: &[InboxNotification]) {
    let read: HashSet<&str> = newer
        .iter()
        .filter(|item| item.is_read)
        .map(|item| item.event_id.as_str())
        .collect();
    for item in items {
        item.is_read |= read.contains(item.event_id.as_str());
    }
}

/// How long after a change the page is asked for again, so that a burst of them is one request.
const REFRESH_DELAY: Duration = Duration::from_secs(1);
/// The shortest time between two refreshes.
const REFRESH_SPACING: Duration = Duration::from_secs(3);

/// How long to wait for the next refresh, `since_last` after the one before.
pub fn refresh_wait(since_last: Option<Duration>) -> Duration {
    since_last.map_or(REFRESH_DELAY, |since| {
        REFRESH_SPACING.saturating_sub(since).max(REFRESH_DELAY)
    })
}

/// A number that changes with the unread counts of the rooms: when it does, the notifications may
/// have changed. The order of the rooms does not matter.
pub fn unread_fingerprint(rooms: &[RoomSummary]) -> u64 {
    rooms
        .iter()
        .filter(|room| room.unread_notifications > 0 || room.unread_highlights > 0)
        .map(|room| {
            let mut hasher = DefaultHasher::new();
            (&room.id, room.unread_notifications, room.unread_highlights).hash(&mut hasher);
            hasher.finish()
        })
        .fold(0, u64::wrapping_add)
}

pub fn new_notifications(count: usize) -> String {
    diddy_i18n::tn!(
        "{{count}} new notification",
        "{{count}} new notifications",
        count
    )
}

pub const NO_NOTIFICATIONS: &str = diddy_i18n::t_mark!("You're all caught up");
pub const NO_NOTIFICATIONS_TEXT: &str = diddy_i18n::t_mark!("New notifications will show up here.");

// --- Saved ------------------------------------------------------------------

/// Longest preview of a saved message before it is cut, in characters.
const SAVED_PREVIEW_CHARS: usize = 300;

pub fn saved_preview(text: &str) -> String {
    if text.chars().count() > SAVED_PREVIEW_CHARS {
        let cut: String = text.chars().take(SAVED_PREVIEW_CHARS).collect();
        format!("{cut}...")
    } else {
        text.to_owned()
    }
}

/// The line above a saved message: "Alice in Rust" once its sender is known,
/// else the room. A direct message is named after the other person, so there
/// the sender alone says it all ("Bob", not "Bob in Bob").
pub fn saved_heading(sender: Option<&str>, room: &str, is_direct: bool) -> String {
    match sender {
        Some(sender) if is_direct || sender.trim() == room.trim() => sender.to_owned(),
        Some(sender) => diddy_i18n::t!("{{sender}} in {{room}}", sender = sender, room = room),
        None => room.to_owned(),
    }
}

pub const SAVED_GONE: &str =
    diddy_i18n::t_mark!("This message is gone (deleted, or no longer available to you).");
pub const SAVED_EXPIRED: &str =
    diddy_i18n::t_mark!("This message is past the room's retention time.");
pub const SAVED_NOT_JOINED: &str = diddy_i18n::t_mark!(
    "This message is in a room you are not in any more, so it cannot be shown."
);
pub const SAVED_EMPTY_TITLE: &str = diddy_i18n::t_mark!("No saved messages");
pub const SAVED_EMPTY_TEXT: &str = diddy_i18n::t_mark!(
    "Right-click a message and choose Save message. Your list is the same on all your devices."
);
/// The same on a phone, where nothing is clicked.
pub const SAVED_EMPTY_ON_PHONE: &str = diddy_i18n::t_mark!(
    "Hold a finger on a message and choose Save message. Your list is the same on all your devices."
);
pub const SAVED_REMOVE_FAILED: &str =
    diddy_i18n::t_mark!("Could not remove this bookmark. Please try again.");

// --- Invites ----------------------------------------------------------------

/// The three tabs of the Invites page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InviteGroup {
    /// From someone the user shares a room with.
    #[default]
    Primary,
    /// From someone outside the user's rooms.
    Public,
    /// Bad words, or a sender banned from one of the user's rooms.
    Spam,
}

impl InviteGroup {
    pub const ALL: [InviteGroup; 3] = [Self::Primary, Self::Public, Self::Spam];

    pub fn label(self) -> &'static str {
        match self {
            Self::Primary => diddy_i18n::t!("Primary"),
            Self::Public => diddy_i18n::t!("Public"),
            Self::Spam => diddy_i18n::t!("Spam"),
        }
    }

    /// Title and line of an empty tab. `public` is how many invites wait in
    /// that tab: with some there the user is not caught up, least of all
    /// somebody new, whose first invite is always one of them.
    pub fn empty_text(self, public: usize) -> (&'static str, &'static str) {
        match self {
            Self::Primary if public > 0 => (
                diddy_i18n::t!("No Primary Invites"),
                diddy_i18n::t!("Invites from people you do not know yet are waiting under Public."),
            ),
            Self::Primary => (
                diddy_i18n::t!("You're all caught up"),
                diddy_i18n::t!("Invites from people you share a room with show up here."),
            ),
            Self::Public => (
                diddy_i18n::t!("No Public Invites"),
                diddy_i18n::t!("Invites from people you do not share a room with show up here."),
            ),
            Self::Spam => (
                diddy_i18n::t!("No Spam Invites"),
                diddy_i18n::t!("Invites that look like spam show up here."),
            ),
        }
    }

    pub fn shows_avatars(self) -> bool {
        self == Self::Primary
    }
}

static BAD_WORDS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    include_str!("bad_words.txt")
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect()
});

/// All of [`BAD_WORDS`] at once: one pass over a text, not one for each word.
static BAD_WORD_SEARCH: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::new(BAD_WORDS.iter()).expect("the list is far below the limits of the search")
});

/// Whether the text contains a word of [`BAD_WORDS`].
pub fn has_bad_words(text: &str) -> bool {
    let text = text.to_lowercase();
    // Overlapping: one that is part of a longer word must not hide another.
    BAD_WORD_SEARCH.find_overlapping_iter(&text).any(|found| {
        let word = &text[found.range()];
        let before = text[..found.start()].chars().next_back();
        let after = text[found.end()..].chars().next();
        at_edge(before, word.chars().next()) && at_edge(after, word.chars().next_back())
    })
}

/// Whether a match may end here.
fn at_edge(outside: Option<char>, inside: Option<char>) -> bool {
    let in_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    outside == Some('_') || in_word(outside) != in_word(inside)
}

/// The tab an invite belongs to.
pub fn invite_group(invite: &InviteSummary, details: Option<&InviteDetails>) -> InviteGroup {
    let texts = [
        Some(invite.name.as_str()),
        invite.inviter_name.as_deref(),
        invite.inviter_id.as_deref(),
        details.map(|details| details.topic.as_str()),
        details.and_then(|details| details.reason.as_deref()),
    ];
    if details.is_some_and(|details| details.sender_banned)
        || texts.into_iter().flatten().any(has_bad_words)
    {
        InviteGroup::Spam
    } else if details.is_some_and(|details| details.shares_room) {
        InviteGroup::Primary
    } else {
        InviteGroup::Public
    }
}

/// A room can be invited again by someone else while a lookup is running.
type InviteKey = (String, Option<String>);

fn invite_key(invite: &InviteSummary) -> InviteKey {
    (invite.room_id.clone(), invite.inviter_id.clone())
}

/// The pending invites, their details and the tab of each. Telling spam apart
/// reads every text of an invite, so that happens when an invite or its details
/// change, not on every redraw.
#[derive(Clone, Debug, Default)]
pub struct SortedInvites {
    invites: Vec<InviteSummary>,
    /// By room ID.
    details: BTreeMap<String, InviteDetails>,
    /// The tab of each of `invites`.
    groups: Vec<InviteGroup>,
}

impl SortedInvites {
    /// Takes over the pending invites. When other rooms invite now, returns
    /// them: their details are to be asked for.
    pub fn set_invites(&mut self, invites: &[InviteSummary]) -> Option<Vec<InviteKey>> {
        if self.invites == invites {
            return None;
        }
        let keys: Vec<_> = invites.iter().map(invite_key).collect();
        let other_rooms = !self.is_for(&keys);
        if other_rooms {
            let previous: BTreeMap<_, _> = self
                .invites
                .iter()
                .map(|invite| (&invite.room_id, &invite.inviter_id))
                .collect();
            let unchanged: HashSet<_> = keys
                .iter()
                .filter(|(room, sender)| previous.get(room) == Some(&sender))
                .map(|(room, _)| room)
                .collect();
            self.details.retain(|room, _| unchanged.contains(room));
        }
        self.invites = invites.to_vec();
        self.sort();
        other_rooms.then_some(keys)
    }

    /// Takes over the details that were asked for `rooms`. An answer for rooms
    /// that changed meanwhile is dropped: the newer request brings its own.
    pub fn set_details(&mut self, rooms: &[InviteKey], details: Vec<InviteDetails>) -> bool {
        if !self.is_for(rooms) {
            return false;
        }
        self.details = details
            .into_iter()
            .map(|details| (details.room_id.clone(), details))
            .collect();
        self.sort();
        true
    }

    /// The invites of one tab.
    pub fn in_group(&self, group: InviteGroup) -> Vec<&InviteSummary> {
        self.invites
            .iter()
            .zip(&self.groups)
            .filter_map(|(invite, found)| (*found == group).then_some(invite))
            .collect()
    }

    pub fn count(&self, group: InviteGroup) -> usize {
        self.groups.iter().filter(|found| **found == group).count()
    }

    pub fn details(&self, room_id: &str) -> Option<&InviteDetails> {
        self.details.get(room_id)
    }

    fn is_for(&self, rooms: &[InviteKey]) -> bool {
        self.invites
            .iter()
            .map(|invite| (&invite.room_id, &invite.inviter_id))
            .eq(rooms.iter().map(|(room, sender)| (room, sender)))
    }

    fn sort(&mut self) {
        self.groups = self
            .invites
            .iter()
            .map(|invite| invite_group(invite, self.details.get(&invite.room_id)))
            .collect();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteBadge {
    Encrypted,
    DirectMessage,
    Space,
}

impl InviteBadge {
    pub fn label(self) -> &'static str {
        match self {
            Self::Encrypted => diddy_i18n::t!("Encrypted"),
            Self::DirectMessage => diddy_i18n::t!("Direct Message"),
            Self::Space => diddy_i18n::t!("Space"),
        }
    }
}

pub fn invite_badges(invite: &InviteSummary, details: Option<&InviteDetails>) -> Vec<InviteBadge> {
    let mut badges = Vec::new();
    if details.is_some_and(|details| details.is_encrypted) {
        badges.push(InviteBadge::Encrypted);
    }
    match invite.kind {
        InviteKind::DirectMessage => badges.push(InviteBadge::DirectMessage),
        InviteKind::Space => badges.push(InviteBadge::Space),
        InviteKind::Room => {}
    }
    badges
}

/// The sender line: "From: Alice (@alice:example.org)". The ID stays next to
/// the name, which anyone can choose.
pub fn invite_from(invite: &InviteSummary) -> String {
    let sender = match (&invite.inviter_name, &invite.inviter_id) {
        (Some(name), Some(id)) => format!("{name} ({id})"),
        (_, Some(id)) => id.clone(),
        _ => diddy_i18n::t!("Unknown").to_owned(),
    };
    diddy_i18n::t!("From: {{sender}}", sender = sender)
}

pub fn invite_reason(reason: &str) -> String {
    diddy_i18n::t!("Reason: {{reason}}", reason = reason)
}

/// "3 Spam Invites".
pub fn spam_count_title(count: usize) -> String {
    diddy_i18n::tn!("{{count}} Spam Invite", "{{count}} Spam Invites", count)
}

/// A bulk action of the Public or Spam tab of the invites.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BulkAction {
    Decline,
    Report,
    Block,
}

/// The confirmation of a bulk action on `count` invites (or, for Block,
/// senders): title, text and the confirming button.
pub fn bulk_confirmation(action: BulkAction, count: usize) -> (String, &'static str, &'static str) {
    match action {
        BulkAction::Decline => (
            diddy_i18n::tn!(
                "Decline {{count}} Invite?",
                "Decline {{count}} Invites?",
                count
            ),
            diddy_i18n::t!("Every invite in this list is declined. This cannot be undone."),
            diddy_i18n::t!("Decline All"),
        ),
        BulkAction::Report => (
            diddy_i18n::tn!(
                "Report {{count}} Invite?",
                "Report {{count}} Invites?",
                count
            ),
            diddy_i18n::t!(
                "Every room in this list is reported to your homeserver's admins as spam."
            ),
            diddy_i18n::t!("Report All"),
        ),
        BulkAction::Block => (
            diddy_i18n::tn!("Block {{count}} Person?", "Block {{count}} People?", count),
            diddy_i18n::t!(
                "You no longer see their messages and invites. You can unblock them in Settings → Account."
            ),
            diddy_i18n::t!("Block All"),
        ),
    }
}

/// The senders of `invites`, once each, in order.
pub fn senders<'a>(invites: &[&'a InviteSummary]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    invites
        .iter()
        .filter_map(|invite| invite.inviter_id.as_deref())
        .filter(|sender| seen.insert(*sender))
        .collect()
}

/// The senders "Block All" still has to block: those of `invites` that are
/// not on the ignore list yet, once each.
pub fn senders_to_block<'a>(invites: &[&'a InviteSummary], ignored: &[String]) -> Vec<&'a str> {
    senders(invites)
        .into_iter()
        .filter(|sender| !ignored.iter().any(|user| user == sender))
        .collect()
}

pub const SPAM_WARNING: &str = diddy_i18n::t_mark!(
    "Careful: invites here may be abusive or come from someone who was banned from a room."
);
/// The reason sent with "Report All".
pub const SPAM_REPORT_REASON: &str = "This invite is spam.";

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::space_model::changed_rows;

    fn notification(room: &str, event: &str, read: bool) -> InboxNotification {
        InboxNotification {
            room_id: room.into(),
            room_name: format!("Room {room}"),
            event_id: event.into(),
            sender_id: "@a:x".into(),
            sender_name: "a".into(),
            timestamp_ms: 0,
            body: diddy_core::PreviewText::Written("hi".into()),
            is_read: read,
            is_highlight: false,
            trust: None,
        }
    }

    fn feed(items: &[(&str, &str, bool)], next: Option<&str>) -> Result<NotificationFeed, String> {
        Ok(NotificationFeed {
            notifications: items
                .iter()
                .map(|(room, event, read)| notification(room, event, *read))
                .collect(),
            next_token: next.map(str::to_owned),
        })
    }

    #[test]
    fn notifications_page_on_and_group_by_room() {
        let mut list = NotificationList::default();
        let first = list.reload(true);
        assert!(first.only_highlight);
        assert_eq!(first.from, None);
        assert!(list.apply(
            first.generation,
            feed(&[("!a", "$1", true), ("!a", "$2", false)], Some("t1"))
        ));
        let second = list.load_more().unwrap();
        assert_eq!(second.from.as_deref(), Some("t1"));
        assert!(list.apply(
            second.generation,
            feed(
                &[("!a", "$2", false), ("!b", "$3", true), ("!a", "$4", true)],
                None
            )
        ));
        assert_eq!(*list.status(), FeedStatus::End);
        let groups = list.groups();
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].items, 0..2);
        assert!(groups[0].unread);
        assert_eq!(groups[0].room_name, "Room !a");
        assert!(!groups[1].unread);
        assert_eq!(groups[2].items, 3..4);

        list.mark_room_read("!a");
        assert!(list.groups().iter().all(|group| !group.unread));
    }

    #[test]
    fn each_message_is_a_row_of_its_own_between_the_header_and_the_end() {
        let mut list = NotificationList::default();
        let request = list.reload(false);
        assert!(list.apply(
            request.generation,
            feed(
                &[("!a", "$1", true), ("!a", "$2", true), ("!b", "$3", true)],
                None
            )
        ));
        let (keys, rows) = list.rows();
        let groups = list.groups();
        let message = |index, first, last| FeedRow::Message { index, first, last };
        assert_eq!(
            rows,
            [
                FeedRow::Top,
                FeedRow::Header(groups[0].clone()),
                message(0, true, false),
                message(1, false, true),
                FeedRow::Header(groups[1].clone()),
                message(2, true, true),
                FeedRow::End,
            ]
        );
        assert_eq!(keys.len(), rows.len());
    }

    #[test]
    fn a_page_takes_the_place_of_the_end_and_leaves_the_rows_above() {
        let mut list = NotificationList::default();
        let first = list.reload(false);
        assert!(list.apply(first.generation, feed(&[("!a", "$1", true)], Some("t1"))));
        let (before, _) = list.rows();
        let second = list.load_more().unwrap();
        assert!(list.apply(
            second.generation,
            feed(&[("!a", "$2", true), ("!b", "$3", true)], None)
        ));
        let (after, _) = list.rows();
        // "$1" is not the bottom of its card any more and stays the same row. The end goes.
        assert_eq!(changed_rows(&before, &after), Some((3..4, 4)));
    }

    #[test]
    fn what_is_new_comes_in_without_replacing_a_row() {
        let mut list = loaded();
        let (before, _) = list.rows();
        let refresh = list.refresh().unwrap();
        list.apply_refresh(
            refresh.generation,
            feed(&[("!b", "$3", false), ("!a", "$2", false)], None),
            true,
        );
        // The header and the row of "$3", between the top and the rows that were there.
        let (after, _) = list.rows();
        assert_eq!(changed_rows(&before, &after), Some((1..1, 2)));
    }

    #[test]
    fn a_new_filter_drops_late_answers() {
        let mut list = NotificationList::default();
        let all = list.reload(false);
        let highlighted = list.reload(true);
        assert!(!list.apply(all.generation, feed(&[("!a", "$1", true)], None)));
        assert!(list.items().is_empty());
        assert!(list.apply(highlighted.generation, Err("offline".into())));
        assert_eq!(*list.status(), FeedStatus::Failed("offline".into()));
        let again = list.retry().unwrap();
        assert!(again.only_highlight);
        assert!(list.apply(again.generation, feed(&[], None)));
        assert!(list.groups().is_empty());
        assert_eq!(list.retry(), None);
    }

    #[test]
    fn empty_pages_load_on_until_the_server_goes_in_circles() {
        let mut list = NotificationList::default();
        let mut request = list.reload(false);
        let mut asked = 0;
        loop {
            asked += 1;
            list.apply(request.generation, feed(&[], Some(&format!("t{asked}"))));
            if !list.wants_more_now() {
                break;
            }
            request = list.load_more().unwrap();
        }
        assert_eq!(asked, MAX_EMPTY_PAGES);
        assert_eq!(*list.status(), FeedStatus::End);
    }

    fn events(list: &NotificationList) -> Vec<&str> {
        list.items()
            .iter()
            .map(|item| item.event_id.as_str())
            .collect()
    }

    fn read(list: &NotificationList) -> Vec<&str> {
        list.items()
            .iter()
            .filter(|item| item.is_read)
            .map(|item| item.event_id.as_str())
            .collect()
    }

    /// A list with `$2` and `$1`, both unread, and more to load.
    fn loaded() -> NotificationList {
        let mut list = NotificationList::default();
        let first = list.reload(false);
        list.apply(
            first.generation,
            feed(&[("!a", "$2", false), ("!a", "$1", false)], Some("t1")),
        );
        list
    }

    #[test]
    fn a_refresh_puts_new_notifications_in_front() {
        let mut list = loaded();
        let refresh = list.refresh().unwrap();
        assert!(refresh.refresh);
        assert_eq!(refresh.from, None);
        assert!(list.apply_refresh(
            refresh.generation,
            feed(&[("!a", "$3", false), ("!a", "$2", true)], Some("t9")),
            true
        ));
        assert_eq!(events(&list), ["$3", "$2", "$1"]);
        assert_eq!(read(&list), ["$2"]);
        assert_eq!(list.waiting(), 0);
        // Paging goes on where it was, not where the refreshed page ends.
        assert_eq!(list.load_more().unwrap().from.as_deref(), Some("t1"));
    }

    #[test]
    fn new_notifications_wait_while_the_list_is_scrolled_down() {
        let mut list = loaded();
        let refresh = list.refresh().unwrap();
        list.apply_refresh(
            refresh.generation,
            feed(&[("!a", "$3", false), ("!a", "$2", true)], Some("t9")),
            false,
        );
        assert_eq!(events(&list), ["$2", "$1"]);
        assert_eq!(read(&list), ["$2"]);
        assert_eq!(list.waiting(), 1);
        list.show_waiting();
        assert_eq!(events(&list), ["$3", "$2", "$1"]);
        assert_eq!(list.waiting(), 0);
    }

    #[test]
    fn more_than_a_page_of_new_notifications_replaces_the_list() {
        let mut list = loaded();
        let older = list.load_more().unwrap();
        let refresh = list.refresh().unwrap();
        list.apply_refresh(
            refresh.generation,
            feed(&[("!a", "$9", false), ("!a", "$8", false)], Some("t8")),
            false,
        );
        assert_eq!(events(&list), ["$2", "$1"]);
        assert_eq!(list.waiting(), 2);
        list.show_waiting();
        assert_eq!(events(&list), ["$9", "$8"]);
        assert_eq!(*list.status(), FeedStatus::More);
        // The page that was loading for the old list would leave a gap behind the new one.
        assert!(!list.apply(older.generation, feed(&[("!a", "$0", false)], None)));
        assert_eq!(list.load_more().unwrap().from.as_deref(), Some("t8"));
    }

    #[test]
    fn marked_as_read_stays_read() {
        let mut list = loaded();
        let refresh = list.refresh().unwrap();
        list.apply_refresh(
            refresh.generation,
            feed(&[("!a", "$3", false), ("!a", "$2", false)], None),
            false,
        );
        list.mark_room_read("!a");
        // The server has not heard of it yet.
        let again = list.refresh().unwrap();
        list.apply_refresh(
            again.generation,
            feed(&[("!a", "$3", false), ("!a", "$2", false)], None),
            true,
        );
        assert_eq!(read(&list), ["$3", "$2", "$1"]);
    }

    #[test]
    fn a_failed_refresh_keeps_the_list() {
        let mut list = loaded();
        let refresh = list.refresh().unwrap();
        assert!(!list.apply_refresh(refresh.generation, Err("offline".into()), true));
        assert_eq!(events(&list), ["$2", "$1"]);
        assert_eq!(*list.status(), FeedStatus::More);
        assert!(list.refresh().is_some());
    }

    #[test]
    fn a_change_that_cannot_be_asked_about_is_remembered() {
        let mut list = NotificationList::default();
        let first = list.reload(false);
        assert_eq!(list.refresh(), None);
        assert!(!list.wants_refresh());
        list.apply(first.generation, feed(&[], None));
        assert!(list.wants_refresh());
        let refresh = list.refresh().unwrap();
        assert!(!list.wants_refresh());
        assert_eq!(list.refresh(), None);
        list.apply_refresh(refresh.generation, feed(&[("!a", "$1", false)], None), true);
        assert!(list.wants_refresh());
        assert_eq!(events(&list), ["$1"]);
    }

    #[test]
    fn refreshes_are_delayed_and_spaced() {
        let seconds = Duration::from_secs;
        assert_eq!(refresh_wait(None), seconds(1));
        assert_eq!(refresh_wait(Some(Duration::ZERO)), seconds(3));
        assert_eq!(refresh_wait(Some(seconds(1))), seconds(2));
        assert_eq!(refresh_wait(Some(seconds(60))), seconds(1));
    }

    #[test]
    fn the_fingerprint_follows_the_unread_counts_only() {
        let room = |id: &str, notifications, highlights| RoomSummary {
            id: id.into(),
            unread_notifications: notifications,
            unread_highlights: highlights,
            ..Default::default()
        };
        let before = unread_fingerprint(&[room("!a", 1, 0), room("!b", 0, 0)]);
        assert_eq!(
            before,
            unread_fingerprint(&[room("!c", 0, 0), room("!a", 1, 0)])
        );
        assert_ne!(before, unread_fingerprint(&[room("!a", 2, 0)]));
        assert_ne!(before, unread_fingerprint(&[room("!a", 1, 1)]));
        // Read in one room and new in another leaves the sum as it was.
        assert_ne!(before, unread_fingerprint(&[room("!b", 1, 0)]));
        assert_eq!(new_notifications(1), "1 new notification");
        assert_eq!(new_notifications(3), "3 new notifications");
    }

    #[test]
    fn saved_texts() {
        assert_eq!(saved_preview("short"), "short");
        let long = "x".repeat(301);
        assert_eq!(saved_preview(&long), format!("{}...", "x".repeat(300)));
        assert_eq!(saved_heading(Some("Alice"), "Rust", false), "Alice in Rust");
        assert_eq!(saved_heading(None, "Rust", false), "Rust");
    }

    #[test]
    fn saved_heading_in_a_direct_message_is_the_sender() {
        assert_eq!(saved_heading(Some("bob"), "bob", true), "bob");
        assert_eq!(saved_heading(Some("Luis"), "bob", true), "Luis");
        assert_eq!(saved_heading(None, "bob", true), "bob");
        // A room that happens to carry the sender's name reads the same.
        assert_eq!(saved_heading(Some("bob"), "bob", false), "bob");
    }

    fn invite(name: &str, kind: InviteKind, sender: Option<&str>) -> InviteSummary {
        InviteSummary {
            room_id: format!("!{name}"),
            name: name.into(),
            avatar_url: None,
            kind,
            inviter_id: sender.map(str::to_owned),
            inviter_name: None,
        }
    }

    fn details(room: &str, shares: bool, banned: bool) -> InviteDetails {
        InviteDetails {
            room_id: room.into(),
            shares_room: shares,
            sender_banned: banned,
            ..Default::default()
        }
    }

    #[test]
    fn bad_words_are_whole_words() {
        assert!(has_bad_words("Free SHIT here"));
        assert!(has_bad_words("my_shit_room"));
        assert!(has_bad_words("free-shit"));
        assert!(!has_bad_words("Shitake mushrooms"));
        assert!(!has_bad_words("Classic assignment"));
        assert!(!has_bad_words(""));
    }

    /// The search as it was, one word after the other: the answers to keep.
    fn has_bad_words_word_by_word(text: &str) -> bool {
        let lower = text.to_lowercase();
        BAD_WORDS.iter().any(|word| {
            lower.match_indices(word).any(|(start, _)| {
                let before = lower[..start].chars().next_back();
                let after = lower[start + word.len()..].chars().next();
                at_edge(before, word.chars().next()) && at_edge(after, word.chars().next_back())
            })
        })
    }

    fn same_answer(text: &str) {
        assert_eq!(
            has_bad_words(text),
            has_bad_words_word_by_word(text),
            "{text:?}"
        );
    }

    /// What a word can have next to it.
    const AROUND: [&str; 16] = [
        "", " ", "_", "-", ".", "!", "*", "+", "a", "S", "1", "é", "ß", "İ", "界", "🦀",
    ];

    #[test]
    fn one_pass_answers_like_word_by_word() {
        for text in [
            "",
            "Shitake mushrooms",
            "Classic assignment",
            "xxxx xxx_ _xxx",
            "a bitch_",
            "ASSHOLE",
            "İass",
            "assé",
            "éass",
        ] {
            same_answer(text);
        }
        // Every word, at both ends of a text and next to everything.
        for word in BAD_WORDS.iter() {
            for around in AROUND {
                same_answer(&format!("{around}{word}"));
                same_answer(&format!("{word}{around}"));
                same_answer(&format!("{around}{}{around}", word.to_uppercase()));
            }
            // A word that overlaps itself, and one that ends short.
            for (at, _) in word.char_indices().skip(1) {
                same_answer(&format!("{}{word}", &word[..at]));
                same_answer(&word[..at]);
                same_answer(&word[at..]);
            }
        }
    }

    #[test]
    fn one_pass_answers_like_word_by_word_on_made_up_texts() {
        // Xorshift with a fixed seed: the same texts on every run.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut below = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        let mut found = 0;
        for _ in 0..3000 {
            let mut text = String::new();
            for _ in 0..below(8) {
                let word = BAD_WORDS[below(BAD_WORDS.len())];
                let mut cut = below(word.len() + 1);
                while !word.is_char_boundary(cut) {
                    cut -= 1;
                }
                text.push_str(match below(4) {
                    0 => &word[..cut],
                    1 => &word[cut..],
                    2 => AROUND[below(AROUND.len())],
                    _ => word,
                });
                if below(2) == 0 {
                    text.push_str(AROUND[below(AROUND.len())]);
                }
            }
            found += usize::from(has_bad_words(&text));
            same_answer(&text);
        }
        // Both answers come up often.
        assert!((500..2500).contains(&found), "{found}");
    }

    #[test]
    fn every_listed_word_can_match() {
        // The text is lowercased, so a word with a capital letter never would.
        for word in BAD_WORDS.iter() {
            assert_eq!(*word, word.to_lowercase(), "{word}");
            // `_` counts as a word boundary next to any word.
            assert!(has_bad_words(&format!("x _{word}_ x")), "{word}");
        }
    }

    #[test]
    fn a_word_ends_next_to_an_underscore_or_where_the_kind_changes() {
        assert!(at_edge(None, Some('a')));
        assert!(at_edge(Some('_'), Some('a')));
        assert!(at_edge(Some(' '), Some('a')));
        assert!(at_edge(Some('a'), Some('!')));
        assert!(!at_edge(Some('a'), Some('b')));
        assert!(!at_edge(Some('1'), Some('a')));
        assert!(!at_edge(None, Some('*')));
        assert!(!at_edge(Some(' '), Some('*')));
    }

    #[test]
    fn invites_are_grouped_by_sender_and_texts() {
        let friend = invite("Friends", InviteKind::Room, Some("@f:x"));
        assert_eq!(
            invite_group(&friend, Some(&details("!Friends", true, false))),
            InviteGroup::Primary
        );
        assert_eq!(
            invite_group(&friend, Some(&details("!Friends", false, false))),
            InviteGroup::Public
        );
        // Not known yet: a stranger.
        assert_eq!(invite_group(&friend, None), InviteGroup::Public);
        assert_eq!(
            invite_group(&friend, Some(&details("!Friends", true, true))),
            InviteGroup::Spam
        );
        let rude = invite("shit posting", InviteKind::Room, Some("@f:x"));
        assert_eq!(
            invite_group(&rude, Some(&details("!shit posting", true, false))),
            InviteGroup::Spam
        );
        let mut with_reason = details("!Friends", true, false);
        with_reason.reason = Some("you ass".into());
        assert_eq!(invite_group(&friend, Some(&with_reason)), InviteGroup::Spam);
    }

    #[test]
    fn an_invite_moves_when_it_or_its_details_change() {
        let friend = invite("Friends", InviteKind::Room, Some("@f:x"));
        let tabs = |sorted: &SortedInvites| InviteGroup::ALL.map(|group| sorted.count(group));
        let mut sorted = SortedInvites::default();
        assert_eq!(sorted.set_invites(&[]), None);
        let rooms = sorted.set_invites(std::slice::from_ref(&friend)).unwrap();
        assert_eq!(rooms, [("!Friends".into(), Some("@f:x".into()))]);
        assert_eq!(tabs(&sorted), [0, 1, 0]);
        assert!(sorted.set_details(&rooms, vec![details("!Friends", true, false)]));
        assert_eq!(tabs(&sorted), [1, 0, 0]);
        assert_eq!(sorted.in_group(InviteGroup::Primary), [&friend]);
        // The sender got banned.
        assert!(sorted.set_details(&rooms, vec![details("!Friends", true, true)]));
        assert_eq!(tabs(&sorted), [0, 0, 1]);
        assert!(sorted.set_details(&rooms, vec![details("!Friends", true, false)]));
        // The same room under another name: no new request, another tab.
        let renamed = InviteSummary {
            name: "shit posting".into(),
            ..friend.clone()
        };
        assert_eq!(sorted.set_invites(std::slice::from_ref(&renamed)), None);
        assert_eq!(tabs(&sorted), [0, 0, 1]);
        assert!(!sorted.set_details(&[], Vec::new()));
        assert_eq!(tabs(&sorted), [0, 0, 1]);
    }

    #[test]
    fn re_inviting_the_same_room_does_not_inherit_the_previous_sender() {
        let mut page = SortedInvites::default();
        let first = invite("Friends", InviteKind::Room, Some("@f:x"));
        let next = invite("Friends", InviteKind::Room, Some("@g:x"));
        let old = page.set_invites(&[first]).unwrap();
        page.set_details(&old, vec![details("!Friends", true, true)]);
        assert!(page.set_invites(&[next]).is_some());
        assert!(page.details("!Friends").is_none());
        assert!(!page.set_details(&old, vec![details("!Friends", true, true)]));
    }

    #[test]
    fn invite_wording() {
        let dm = invite("Alice", InviteKind::DirectMessage, Some("@alice:x"));
        let mut encrypted = details("!Alice", true, false);
        encrypted.is_encrypted = true;
        assert_eq!(
            invite_badges(&dm, Some(&encrypted))
                .into_iter()
                .map(InviteBadge::label)
                .collect::<Vec<_>>(),
            ["Encrypted", "Direct Message"]
        );
        let space = invite("S", InviteKind::Space, None);
        assert_eq!(
            invite_badges(&space, None)
                .into_iter()
                .map(InviteBadge::label)
                .collect::<Vec<_>>(),
            ["Space"]
        );
        assert_eq!(invite_from(&dm), "From: @alice:x");
        let named = InviteSummary {
            inviter_name: Some("Alice".into()),
            ..dm.clone()
        };
        assert_eq!(invite_from(&named), "From: Alice (@alice:x)");
        assert_eq!(invite_from(&space), "From: Unknown");
        assert_eq!(invite_reason("hi"), "Reason: hi");
        assert_eq!(spam_count_title(3), "3 Spam Invites");
        assert_eq!(
            bulk_confirmation(BulkAction::Decline, 3).0,
            "Decline 3 Invites?"
        );
        assert_eq!(
            bulk_confirmation(BulkAction::Report, 1).0,
            "Report 1 Invite?"
        );
        assert_eq!(bulk_confirmation(BulkAction::Block, 1).0, "Block 1 Person?");
        assert_eq!(bulk_confirmation(BulkAction::Block, 4).0, "Block 4 People?");
        assert_eq!(bulk_confirmation(BulkAction::Block, 4).2, "Block All");
        assert_eq!(InviteGroup::Primary.empty_text(0).0, "You're all caught up");
        assert_eq!(InviteGroup::Primary.empty_text(1).0, "No Primary Invites");
        assert_eq!(InviteGroup::Public.empty_text(0).0, "No Public Invites");
        assert_eq!(InviteGroup::Public.label(), "Public");
        assert_eq!(InviteGroup::Spam.empty_text(1).0, "No Spam Invites");
        let invites = [dm.clone(), dm.clone(), space];
        let refs: Vec<&InviteSummary> = invites.iter().collect();
        assert_eq!(senders(&refs), ["@alice:x"]);
        assert_eq!(senders_to_block(&refs, &[]), ["@alice:x"]);
        assert!(senders_to_block(&refs, &["@alice:x".to_owned()]).is_empty());
        assert!(InviteGroup::Primary.shows_avatars() && !InviteGroup::Spam.shows_avatars());
    }
}
