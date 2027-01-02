//! Where the "New Messages" line of the open room is. It is decided once per visit and then
//! stays while one reads: reading the room moves the server's marker to its end at once, which
//! must not take the line away. It is drawn above the first unread message, as part of its row.

use diddy_core::{ItemKind, SendState, TimelineFilter, TimelineItem};

use crate::timeline_model::{TimelineIndex, latest_event_id};

#[cfg(test)]
mod spec;

/// So many messages of others in one change were not watched, even with the end of the room on
/// screen: what the sync brings at once after a start or a sleep.
pub const LATE: usize = 10;

/// Where "Jump to Unread" goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Goal {
    /// The row of the line.
    Row(usize),
    /// An event that has to be loaded first: the line's, or the one read up to before it.
    Load(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnreadLine {
    /// The first messages of this visit were seen.
    opened: bool,
    /// The newest message when the end of the room was last watched.
    read: Option<String>,
    /// The newest message at the last look.
    newest: Option<String>,
    /// The first unread message: the line is above it.
    line: Option<String>,
    /// Read up to here, and the first unread message after it is not loaded yet.
    far: Option<String>,
    /// The line was on screen: no chip any more, and a new one may take its place.
    passed: bool,
    /// The line was jumped to, and what has to be loaded for it is on its way.
    to_line: bool,
}

/// The rows of the shown messages of others below row `after`. What one wrote oneself one has
/// read.
fn unread<'a>(
    items: &'a [TimelineItem],
    after: usize,
    filter: &'a TimelineFilter,
) -> impl Iterator<Item = usize> + 'a {
    items
        .iter()
        .enumerate()
        .skip(after + 1)
        .filter(move |(_, item)| {
            matches!(&item.kind, ItemKind::Event(event) if !event.is_own && filter.shows(event))
        })
        .map(|(ix, _)| ix)
}

fn event_id(item: &TimelineItem) -> Option<&str> {
    match &item.kind {
        ItemKind::Event(event) => event.event_id.as_deref(),
        _ => None,
    }
}

/// Whether one of the new `items` is a message that is being sent from here. Who answers has
/// read what is there. One's messages from other devices can come together with unread ones.
pub fn answers(items: &[TimelineItem]) -> bool {
    items.iter().any(|item| {
        matches!(&item.kind, ItemKind::Event(event) if event.is_own
            && matches!(event.send_state, SendState::Sending | SendState::Waiting))
    })
}

impl UnreadLine {
    /// The first messages of a visit: the room was read up to `read_up_to`, and `has_unread`
    /// says that the server counts messages after it. Later calls change nothing. Returns whether
    /// there is a line now, or one further up than what is loaded.
    pub fn open(
        &mut self,
        read_up_to: Option<&str>,
        has_unread: bool,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
    ) -> bool {
        if std::mem::replace(&mut self.opened, true) {
            return false;
        }
        self.read = read_up_to.map(str::to_owned);
        let after = read_up_to.and_then(|read| index.event_at(read));
        match after.and_then(|after| unread(items, after, filter).next()) {
            Some(ix) => self.line = event_id(&items[ix]).map(str::to_owned),
            // It is not loaded, or what came after it is yet to come.
            None if has_unread => self.far = self.read.clone(),
            None => {}
        }
        self.line.is_some() || self.far.is_some()
    }

    /// Looks at the messages after they changed. `watching`: the newest ones are on screen with
    /// somebody there. Whether the line is elsewhere now.
    pub fn look(
        &mut self,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
        watching: bool,
    ) -> bool {
        let before = self.line.clone();
        let far = self.far.as_deref().and_then(|far| index.event_at(far));
        // A line that is there stays, unless it was seen and so was everything before what has
        // come now. One that is further up stays as well.
        let free = match self.line {
            Some(_) => self.passed && self.read == self.newest,
            None => self.far.is_none(),
        };
        if let Some(ix) = far.and_then(|after| unread(items, after, filter).next()) {
            self.place(event_id(&items[ix]));
        } else if let Some(after) = self.read.as_deref().and_then(|read| index.event_at(read))
            && free
            && let Some(ix) = unread(items, after, filter).next()
            && (!watching || unread(items, after, filter).nth(LATE - 1).is_some())
        {
            self.place(event_id(&items[ix]));
        }
        self.newest = latest_event_id(items).map(str::to_owned);
        if watching {
            self.saw(latest_event_id(items));
        }
        self.line != before
    }

    fn place(&mut self, line: Option<&str>) {
        if self.line.as_deref() != line {
            self.line = line.map(str::to_owned);
            self.passed = false;
        }
        self.far = None;
    }

    /// The end of the room, with `latest` as its newest message, is watched.
    pub fn saw(&mut self, latest: Option<&str>) {
        if latest.is_some() && self.read.as_deref() != latest {
            self.read = latest.map(str::to_owned);
        }
    }

    /// Everything up to `latest` is read: by a click, by answering or elsewhere. Whether there
    /// was a line, here or further up.
    pub fn read_all(&mut self, latest: Option<&str>) -> bool {
        let had_line = self.line.is_some() || self.far.is_some();
        self.line = None;
        self.far = None;
        self.passed = false;
        self.elsewhere();
        self.saw(latest);
        had_line
    }

    /// The server counts nothing unread any more. If the newest message was watched here, that
    /// is our own doing. Else the room was read elsewhere, or with Escape, and the line goes.
    /// Whether there was one to take away.
    pub fn none_unread(&mut self, index: &TimelineIndex, latest: Option<&str>) -> bool {
        if self.read.as_deref() != latest {
            return self.read_all(latest);
        }
        // What was counted is here by now, if it is something that shows at all.
        if (self.far.as_deref()).is_some_and(|far| index.event_at(far).is_some()) {
            self.far = None;
        }
        false
    }

    /// The line is on screen. Whether that is news.
    pub fn shown(&mut self) -> bool {
        self.line.is_some() && !std::mem::replace(&mut self.passed, true)
    }

    /// The event the line is above.
    pub fn line(&self) -> Option<&str> {
        self.line.as_deref()
    }

    /// The row of the line, if its message is loaded and shows.
    pub fn row(
        &self,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
    ) -> Option<usize> {
        let ix = index.event_at(self.line.as_deref()?)?;
        matches!(&items.get(ix)?.kind, ItemKind::Event(event) if filter.shows(event)).then_some(ix)
    }

    fn goal(
        &self,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
    ) -> Option<Goal> {
        let load = |event: &str| {
            index
                .event_at(event)
                .is_none()
                .then(|| Goal::Load(event.to_owned()))
        };
        if let Some(far) = &self.far {
            return load(far);
        }
        let row = self.row(items, index, filter).map(Goal::Row);
        row.or_else(|| load(self.line.as_deref()?))
    }

    /// Whether "Jump to Unread" shows: there is a line that has not been on screen, and it is not
    /// further down than row `top`, the first one on screen (the number of rows at the end).
    pub fn chip(
        &self,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
        top: usize,
    ) -> bool {
        !self.passed
            && match self.goal(items, index, filter) {
                Some(Goal::Row(row)) => row < top,
                Some(Goal::Load(_)) => true,
                None => false,
            }
    }

    /// "Jump to Unread" was clicked. For a [`Goal::Load`], [`Self::arrived`] tells once it is
    /// loaded that the line is what to show.
    pub fn jump(
        &mut self,
        items: &[TimelineItem],
        index: &TimelineIndex,
        filter: &TimelineFilter,
    ) -> Option<Goal> {
        let goal = self.goal(items, index, filter);
        self.to_line = matches!(goal, Some(Goal::Load(_)));
        goal
    }

    /// The user went elsewhere since the jump, or it did not get there.
    pub fn elsewhere(&mut self) {
        self.to_line = false;
    }

    /// Messages that were asked for are there. Whether the jump to the line waited for them.
    pub fn arrived(&mut self) -> bool {
        std::mem::take(&mut self.to_line)
    }

    /// The room is left.
    pub fn leave(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use diddy_core::{EventContent, EventItem, MessageStyle, UserRef};

    use super::*;

    const ALL: &TimelineFilter = &TimelineFilter::SHOW_ALL;

    fn message(n: usize, own: bool) -> TimelineItem {
        TimelineItem {
            id: n.to_string(),
            kind: ItemKind::Event(EventItem {
                event_id: Some(format!("${n}")),
                transaction_id: None,
                sender: UserRef {
                    id: "@a:b".into(),
                    name: "a".into(),
                    avatar_url: None,
                },
                timestamp_ms: n as u64 * 100,
                is_own: own,
                send_state: SendState::Sent,
                read_receipts: Vec::new(),
                content: EventContent::Message {
                    style: MessageStyle::Text,
                    body: "hi".into(),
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
                relations: Default::default(),
            }),
        }
    }

    /// Messages of others, `$from` to `$to`.
    fn messages(from: usize, to: usize) -> Vec<TimelineItem> {
        (from..=to).map(|n| message(n, false)).collect()
    }

    fn index(items: &[TimelineItem]) -> TimelineIndex {
        let mut index = TimelineIndex::default();
        index.rebuild(items);
        index
    }

    fn open(items: &[TimelineItem], read: &str, has_unread: bool) -> UnreadLine {
        let mut line = UnreadLine::default();
        line.open(Some(read), has_unread, items, &index(items), ALL);
        line
    }

    #[test]
    fn opening_tells_whether_there_is_something_to_draw() {
        let items = messages(1, 5);
        let open = |line: &mut UnreadLine, read, has_unread| {
            line.open(Some(read), has_unread, &items, &index(&items), ALL)
        };
        let mut line = UnreadLine::default();
        assert!(open(&mut line, "$3", true));
        // Only the first answer after the room was opened counts.
        assert!(!open(&mut line, "$2", true));
        // Further up than what is loaded: "Jump to Unread".
        assert!(open(&mut UnreadLine::default(), "$0", true));
        assert!(!open(&mut UnreadLine::default(), "$5", false));
    }

    fn look(line: &mut UnreadLine, items: &[TimelineItem], watching: bool) -> bool {
        line.look(items, &index(items), ALL, watching)
    }

    fn jump(line: &mut UnreadLine, items: &[TimelineItem]) -> Option<Goal> {
        line.jump(items, &index(items), ALL)
    }

    #[test]
    fn the_line_is_above_the_first_unread_message_of_another() {
        let items = messages(1, 3);
        assert_eq!(open(&items, "$1", true).line(), Some("$2"));
        // Also in a muted room, which counts nothing.
        assert_eq!(open(&items, "$1", false).line(), Some("$2"));
        assert_eq!(open(&items, "$3", false).line(), None);

        // What one wrote oneself is read.
        let items = [message(1, false), message(2, true)];
        assert_eq!(open(&items, "$1", false).line(), None);
        let items = [message(1, false), message(2, true), message(3, false)];
        assert_eq!(open(&items, "$1", false).line(), Some("$3"));
    }

    #[test]
    fn only_the_first_messages_of_a_visit_decide() {
        let items = messages(1, 3);
        let mut line = open(&items, "$1", true);
        line.open(Some("$3"), false, &items, &index(&items), ALL);
        assert_eq!(line.line(), Some("$2"));
        line.leave();
        line.open(Some("$3"), false, &items, &index(&items), ALL);
        assert_eq!(line.line(), None);
    }

    #[test]
    fn a_line_further_up_is_loaded_for() {
        let newest = messages(8, 9);
        let mut line = open(&newest, "$1", true);
        assert_eq!(line.line(), None);
        assert!(line.chip(&newest, &index(&newest), ALL, 2));
        assert_eq!(jump(&mut line, &newest), Some(Goal::Load("$1".into())));
        let all = messages(1, 9);
        look(&mut line, &all, false);
        assert!(line.arrived());
        assert_eq!(line.line(), Some("$2"));
        assert_eq!(jump(&mut line, &all), Some(Goal::Row(1)));
        assert!(!line.arrived());

        // Nothing is counted: nothing to load for.
        let line = open(&newest, "$1", false);
        assert!(!line.chip(&newest, &index(&newest), ALL, 2));
    }

    #[test]
    fn unread_messages_that_come_after_the_first_ones_get_the_line() {
        let mut line = open(&messages(1, 1), "$1", true);
        assert!(!line.chip(&messages(1, 1), &index(&messages(1, 1)), ALL, 1));
        assert!(look(&mut line, &messages(1, 3), true));
        assert_eq!(line.line(), Some("$2"));

        // Once the server counts nothing, none are waited for.
        let items = messages(1, 1);
        let mut line = open(&items, "$1", true);
        look(&mut line, &items, true);
        assert!(!line.none_unread(&index(&items), Some("$1")));
        assert!(!look(&mut line, &messages(1, 2), true));
        assert_eq!(line.line(), None);
    }

    #[test]
    fn only_what_comes_unwatched_gets_a_line() {
        let mut line = open(&messages(1, 1), "$1", false);
        look(&mut line, &messages(1, 1), true);
        assert!(!look(&mut line, &messages(1, 2), true));
        // Fewer than come from a sync after a sleep.
        assert!(!look(&mut line, &messages(1, 2 + LATE - 1), true));
        assert_eq!(line.line(), None);
        let latest = 2 + LATE - 1;
        assert!(look(&mut line, &messages(1, latest + 1), false));
        assert_eq!(line.line(), Some(format!("${}", latest + 1).as_str()));

        let mut line = open(&messages(1, 1), "$1", false);
        look(&mut line, &messages(1, 1), true);
        assert!(look(&mut line, &messages(1, 1 + LATE), true));
        assert_eq!(line.line(), Some("$2"));
    }

    #[test]
    fn a_line_stays_until_it_was_seen_and_passed_by() {
        let mut line = open(&messages(1, 2), "$1", true);
        look(&mut line, &messages(1, 2), true);
        // Not seen yet.
        assert!(!look(&mut line, &messages(1, 3), false));
        assert!(line.shown());
        assert!(!line.shown());
        // Seen, but what came before this one was not watched.
        assert!(!look(&mut line, &messages(1, 4), false));
        line.saw(Some("$4"));
        assert!(look(&mut line, &messages(1, 5), false));
        assert_eq!(line.line(), Some("$5"));
    }

    #[test]
    fn reading_everything_takes_the_line_away_for_good() {
        let items = messages(1, 3);
        let mut line = open(&items, "$1", true);
        assert!(line.read_all(Some("$3")));
        assert!(!look(&mut line, &items, false));
        assert_eq!(line.line(), None);
        assert!(!line.read_all(Some("$3")));

        // The count is gone: by our own receipt, or read elsewhere.
        let mut line = open(&items, "$1", true);
        look(&mut line, &items, true);
        assert!(!line.none_unread(&index(&items), Some("$3")));
        assert_eq!(line.line(), Some("$2"));
        let mut line = open(&items, "$1", true);
        look(&mut line, &items, false);
        assert!(line.none_unread(&index(&items), Some("$3")));
        assert_eq!(line.line(), None);
    }

    #[test]
    fn the_chip_shows_for_a_line_above_that_was_not_seen() {
        let items = messages(1, 5);
        let mut line = open(&items, "$2", true);
        let chip = |line: &UnreadLine, top| line.chip(&items, &index(&items), ALL, top);
        // At the end, and scrolled to above the line.
        assert!(chip(&line, 5));
        assert!(!chip(&line, 1));
        line.shown();
        assert!(!chip(&line, 5));
    }

    #[test]
    fn a_line_of_expired_messages_goes_with_them() {
        let items = messages(1, 3);
        let line = open(&items, "$1", true);
        assert_eq!(line.row(&items, &index(&items), ALL), Some(1));
        let expired = TimelineFilter {
            expired_before_ms: Some(250),
            ..TimelineFilter::SHOW_ALL
        };
        assert_eq!(line.row(&items, &index(&items), &expired), None);
        assert!(!line.chip(&items, &index(&items), &expired, 3));
    }

    #[test]
    fn answering_is_told_by_a_message_being_sent() {
        let mut sent = message(1, true);
        assert!(!answers(std::slice::from_ref(&sent)));
        if let ItemKind::Event(event) = &mut sent.kind {
            event.send_state = SendState::Sending;
        }
        assert!(answers(&[message(2, false), sent]));
    }
}
