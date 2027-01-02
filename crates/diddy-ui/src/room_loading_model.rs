//! How far the messages of the open room have come: from the tap on the room over its first
//! messages to the history above them. Answers arrive in any order, also for a room that was left
//! or opened again since. The rule that matters: whoever sees no messages sees that they are
//! coming, that they did not come, or that there are none.

use diddy_core::PAGINATION_BATCH;

use crate::timeline_model::LoadFailure;

/// Messages that fill a tall window. Below that nothing can be scrolled, so older ones are asked
/// for without anybody reaching the top.
pub const FULL_ROWS: usize = 25;

/// Pages asked for that way in a row while something shows: a room that thousands have joined would
/// load all of it to fill a window with one folded row. Scrolling goes on from there.
const FILL_PAGES: u8 = 10;

/// Tells the answers to what the open room asked for from those to an earlier visit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Visit(u64);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum Stage {
    /// No room is open.
    #[default]
    Closed,
    /// The core has yet to send the messages; `kept` ones from before show until then.
    Opening { kept: bool },
    /// They are there and follow what happens in the room.
    Open,
    /// They did not come, and why.
    Failed(String),
}

/// A request for messages at one end of the timeline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Idle,
    Loading,
    /// Not asked for again before the user scrolls or retries, or the connection is back.
    Failed,
}

/// What to do about messages that did not come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Again {
    Nothing,
    /// Open the live timeline.
    Open,
    /// Ask for older messages with [`Loading::start_older`].
    Older,
    /// Ask for newer messages with [`Loading::start_newer`].
    Newer,
}

/// What stands where the messages belong.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Body {
    /// The messages, or the start of a room without any.
    Rows,
    /// Placeholders: messages are on their way.
    Placeholders,
    /// That they did not come, with a button to try again.
    Failed,
}

/// A message that was to be shown and did not come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissedJump {
    pub event_id: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Loading {
    visit: Visit,
    stage: Stage,
    /// The messages around an event, instead of the live timeline.
    around: bool,
    /// What the core goes on sending until it has the messages around an event, and after it
    /// could not get them: those around another event (`true`), the live ones, or nothing.
    before: Option<bool>,
    /// The last jump, if it failed: told until the user goes on.
    missed: Option<MissedJump>,
    older: Page,
    newer: Page,
    reached_start: bool,
    /// The messages around an event go on to the newest one of the room.
    reached_end: bool,
    /// Pages that [`Self::fill`] asked for since the user scrolled.
    filled: u8,
}

impl Loading {
    /// The room is left.
    pub fn close(&mut self) {
        self.begin(Stage::Closed, false);
    }

    /// The live timeline is asked for. `kept`: messages from an earlier visit show meanwhile.
    pub fn open(&mut self, kept: bool) -> Visit {
        // That is also what comes after a jump that failed.
        let missed = self.missed.take();
        let visit = self.begin(Stage::Opening { kept }, false);
        self.missed = missed;
        visit
    }

    /// The messages around an event are asked for instead. The core sends the live timeline all the
    /// same if that has the event, see [`Self::snapshot`].
    pub fn open_around(&mut self) -> Visit {
        let before = match self.stage {
            Stage::Open => Some(self.around),
            Stage::Opening { .. } if self.around => self.before,
            _ => None,
        };
        let visit = self.begin(Stage::Opening { kept: false }, true);
        self.before = before;
        visit
    }

    fn begin(&mut self, stage: Stage, around: bool) -> Visit {
        *self = Self {
            visit: Visit(self.visit.0 + 1),
            stage,
            around,
            ..Self::default()
        };
        self.visit
    }

    /// Whether an answer is to something that was asked during this visit.
    fn answers(&self, visit: Visit) -> bool {
        visit == self.visit
    }

    /// The core sent all messages it has, of the live timeline or of those `around` an event.
    /// Whether they replace kept ones.
    pub fn snapshot(&mut self, around: bool) -> bool {
        let kept = self.is_kept();
        self.stage = Stage::Open;
        self.around = around;
        // The core may have built the timeline again since, with only the newest messages.
        self.reached_start = false;
        self.reached_end = false;
        kept
    }

    /// The live timeline could not be opened. Whether that is news.
    pub fn open_failed(&mut self, visit: Visit, why: String) -> bool {
        let waits = self.answers(visit) && matches!(self.stage, Stage::Opening { .. });
        if waits {
            self.stage = Stage::Failed(why);
        }
        waits
    }

    /// The messages around an event could not be loaded: the core goes on sending what the room
    /// showed before. Where that was nothing, the live timeline has to be opened.
    pub fn around_failed(&mut self, visit: Visit, jump: MissedJump) -> Again {
        if !self.answers(visit) || !matches!(self.stage, Stage::Opening { .. }) {
            return Again::Nothing;
        }
        self.missed = Some(jump);
        if self.before.is_none() {
            return Again::Open;
        }
        self.around = self.before == Some(true);
        self.stage = Stage::Open;
        Again::Nothing
    }

    /// The message that did not come when the user jumped to it.
    pub fn missed(&self) -> Option<&MissedJump> {
        self.missed.as_ref()
    }

    /// The user has seen that, or went elsewhere.
    pub fn dismiss_missed(&mut self) {
        self.missed = None;
    }

    /// Asks for older messages, unless there is nothing to ask for now.
    pub fn start_older(&mut self) -> Option<Visit> {
        let ask = self.stage == Stage::Open && self.older == Page::Idle && !self.reached_start;
        ask.then(|| {
            self.older = Page::Loading;
            self.visit
        })
    }

    /// [`Self::start_older`] while the `rows` there are do not fill the window.
    pub fn fill(&mut self, rows: usize) -> Option<Visit> {
        if rows >= FULL_ROWS || (rows > 0 && self.filled >= FILL_PAGES) {
            return None;
        }
        let visit = self.start_older()?;
        self.filled = self.filled.saturating_add(1);
        Some(visit)
    }

    /// How many events to ask for: more at a time where the pages before have not filled the
    /// window, as in a room of updates that the settings hide. Each takes a round trip.
    pub fn page_size(&self) -> u16 {
        match self.filled {
            0 | 1 => PAGINATION_BATCH,
            _ => 100,
        }
    }

    /// Older messages have come, `Ok(true)` with the start of the room, or not. Whether that
    /// concerns what is shown.
    pub fn older_done(&mut self, visit: Visit, result: Result<bool, ()>) -> bool {
        if !self.answers(visit) {
            return false;
        }
        self.older = match result {
            Ok(_) => Page::Idle,
            Err(()) => Page::Failed,
        };
        self.reached_start |= result == Ok(true);
        true
    }

    /// Asks for newer messages, which only a timeline around an event lacks, until it has the
    /// newest one.
    pub fn start_newer(&mut self) -> Option<Visit> {
        let ask = self.stage == Stage::Open
            && self.around
            && self.newer == Page::Idle
            && !self.reached_end;
        ask.then(|| {
            self.newer = Page::Loading;
            self.visit
        })
    }

    pub fn newer_done(&mut self, visit: Visit, result: Result<bool, ()>) -> bool {
        if !self.answers(visit) {
            return false;
        }
        self.newer = match result {
            Ok(_) => Page::Idle,
            Err(()) => Page::Failed,
        };
        self.reached_end |= result == Ok(true);
        true
    }

    /// Whether the live timeline takes the place of the one around an event: the user, who is
    /// `at_end` of what shows, has read on to the newest message of the room. Not before: what
    /// is still below would be skipped.
    pub fn goes_live(&self, at_end: bool) -> bool {
        self.is_open() && self.around && self.reached_end && at_end
    }

    /// The first item is the start of the room.
    pub fn saw_start(&mut self) {
        self.reached_start = true;
    }

    /// The user scrolls: what failed may be asked for again.
    pub fn scrolled(&mut self) {
        self.filled = 0;
        for page in [&mut self.older, &mut self.newer] {
            if *page == Page::Failed {
                *page = Page::Idle;
            }
        }
    }

    /// The user wants what failed again, or the connection is back.
    pub fn again(&mut self) -> Again {
        if matches!(self.stage, Stage::Failed(_)) {
            return Again::Open;
        }
        let again = match (self.older, self.newer) {
            (Page::Failed, _) => Again::Older,
            (_, Page::Failed) => Again::Newer,
            _ => Again::Nothing,
        };
        self.scrolled();
        again
    }

    /// Whether the messages are there and follow the room.
    pub fn is_open(&self) -> bool {
        self.stage == Stage::Open
    }

    /// Whether changes belong to the messages that are there. Those of a room that was left come
    /// late, and have nothing to do with what shows until its messages are sent again.
    pub fn takes_changes(&self) -> bool {
        self.is_open() || (self.around && self.before.is_some())
    }

    /// Whether the core has yet to send the messages.
    pub fn is_opening(&self) -> bool {
        matches!(self.stage, Stage::Opening { .. })
    }

    /// Whether messages of an earlier visit show until the core sends them.
    pub fn is_kept(&self) -> bool {
        self.stage == Stage::Opening { kept: true }
    }

    pub fn is_around(&self) -> bool {
        self.around
    }

    /// Whether the messages on screen are those around an event, also while those around another
    /// one are asked for. Unlike [`Self::is_around`], which is about what was asked for last.
    pub fn shows_around(&self) -> bool {
        match self.stage {
            Stage::Open => self.around,
            Stage::Opening { .. } => self.before == Some(true),
            Stage::Closed | Stage::Failed(_) => false,
        }
    }

    pub fn reached_start(&self) -> bool {
        self.reached_start
    }

    pub fn loads_older(&self) -> bool {
        self.older == Page::Loading
    }

    /// What did not come and why, if the user has to know.
    pub fn failure(&self) -> Option<(LoadFailure, Option<&str>)> {
        if let Stage::Failed(why) = &self.stage {
            return Some((LoadFailure::Open, Some(why)));
        }
        let page = match (self.older, self.newer) {
            (Page::Failed, _) if !self.reached_start => LoadFailure::History,
            (_, Page::Failed) => LoadFailure::Newer,
            _ => return None,
        };
        Some((page, None))
    }

    /// Whether the room is drawn as it was `before`, with the same messages. That those of an
    /// earlier visit are now the ones of the core does not show.
    pub fn looks_as(&self, before: &Self) -> bool {
        let drawn = |loading: &Self| (loading.body(false), loading.loads_older(), loading.around);
        drawn(self) == drawn(before)
            && self.failure() == before.failure()
            && self.missed == before.missed
    }

    /// What to show, with or without a `visible` message.
    pub fn body(&self, visible: bool) -> Body {
        if visible || self.stage == Stage::Closed {
            return Body::Rows;
        }
        if self.failure().is_some() {
            return Body::Failed;
        }
        if self.is_open() && self.reached_start {
            return Body::Rows;
        }
        Body::Placeholders
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn missed(event_id: &str) -> MissedJump {
        MissedJump {
            event_id: event_id.into(),
            why: "offline".into(),
        }
    }

    fn opened() -> Loading {
        let mut loading = Loading::default();
        loading.open(false);
        loading.snapshot(false);
        loading
    }

    #[test]
    fn an_empty_room_shows_placeholders_until_its_start_is_there() {
        let mut loading = Loading::default();
        assert_eq!(loading.body(false), Body::Rows);
        loading.open(false);
        assert_eq!(loading.body(false), Body::Placeholders);
        // The core has nothing yet: that is not an empty room.
        assert!(!loading.snapshot(false));
        assert_eq!(loading.body(false), Body::Placeholders);
        let visit = loading.fill(0).unwrap();
        assert_eq!(loading.fill(0), None);
        assert_eq!(loading.body(false), Body::Placeholders);
        assert!(loading.older_done(visit, Ok(true)));
        assert_eq!(loading.body(false), Body::Rows);
        assert_eq!(loading.fill(0), None);
    }

    #[test]
    fn what_was_kept_looks_the_same_once_the_core_has_sent_it() {
        let mut loading = Loading::default();
        loading.open(true);
        let kept = loading.clone();
        loading.snapshot(false);
        assert!(loading.looks_as(&kept));
        // The spinner over the messages.
        assert!(loading.start_older().is_some());
        assert!(!loading.looks_as(&kept));

        let mut loading = Loading::default();
        let visit = loading.open(true);
        let kept = loading.clone();
        loading.open_failed(visit, "offline".into());
        let failed = loading.clone();
        assert!(!loading.looks_as(&kept));
        loading.snapshot(false);
        assert!(!loading.looks_as(&failed));

        // A room without messages: its start takes the place of the placeholders.
        let mut loading = Loading::default();
        loading.open(true);
        let kept = loading.clone();
        loading.snapshot(false);
        loading.saw_start();
        assert!(!loading.looks_as(&kept));
    }

    #[test]
    fn messages_that_did_not_come_can_be_asked_for_again() {
        let mut loading = opened();
        let visit = loading.fill(3).unwrap();
        loading.older_done(visit, Err(()));
        assert_eq!(loading.body(false), Body::Failed);
        assert_eq!(loading.body(true), Body::Rows);
        assert_eq!(loading.failure(), Some((LoadFailure::History, None)));
        assert_eq!(loading.fill(3), None);
        assert_eq!(loading.again(), Again::Older);
        assert!(loading.start_older().is_some());

        let mut loading = Loading::default();
        let visit = loading.open(true);
        assert!(loading.open_failed(visit, "offline".into()));
        assert_eq!(loading.body(false), Body::Failed);
        assert_eq!(
            loading.failure(),
            Some((LoadFailure::Open, Some("offline")))
        );
        assert_eq!(loading.again(), Again::Open);
    }

    #[test]
    fn newer_messages_that_did_not_come_can_be_asked_for_again() {
        let mut loading = Loading::default();
        loading.open_around();
        loading.snapshot(true);
        // Whether there are older ones says nothing about newer ones.
        loading.saw_start();
        let visit = loading.start_newer().unwrap();
        assert!(loading.newer_done(visit, Err(())));
        assert_eq!(loading.failure(), Some((LoadFailure::Newer, None)));
        assert_eq!(loading.start_newer(), None);
        assert_eq!(loading.again(), Again::Newer);
        assert_eq!(loading.failure(), None);
        assert!(loading.start_newer().is_some());
    }

    #[test]
    fn the_live_timeline_takes_over_at_the_end_of_the_messages_around_an_event() {
        let mut loading = Loading::default();
        loading.open_around();
        loading.snapshot(true);
        assert!(!loading.goes_live(true));
        let visit = loading.start_newer().unwrap();
        loading.newer_done(visit, Ok(false));
        assert!(!loading.goes_live(true));
        let visit = loading.start_newer().unwrap();
        loading.newer_done(visit, Ok(true));
        // Only once the user is there, and there is no page left to ask for.
        assert!(!loading.goes_live(false));
        assert!(loading.goes_live(true));
        assert_eq!(loading.start_newer(), None);
        // The live timeline is nothing that takes over from itself.
        loading.open(true);
        assert!(!loading.goes_live(true));
        loading.snapshot(false);
        assert!(!loading.goes_live(true));
    }

    #[test]
    fn the_rows_around_an_event_show_until_others_replace_them() {
        let mut loading = opened();
        assert!(!loading.shows_around());
        loading.open_around();
        // Still the live ones.
        assert!(!loading.shows_around());
        loading.snapshot(true);
        assert!(loading.shows_around());
        let visit = loading.open_around();
        assert!(loading.shows_around());
        loading.around_failed(visit, missed("$a"));
        assert!(loading.shows_around());
        loading.open(true);
        assert!(!loading.shows_around());
    }

    #[test]
    fn a_failed_jump_goes_back_to_what_was_shown_or_opens_the_room() {
        let mut loading = opened();
        let visit = loading.open_around();
        assert_eq!(loading.around_failed(visit, missed("$a")), Again::Nothing);
        assert!(loading.is_open() && !loading.is_around());

        // Straight from a notification there is nothing to go back to.
        let mut loading = Loading::default();
        let visit = loading.open_around();
        assert_eq!(loading.around_failed(visit, missed("$a")), Again::Open);
    }

    #[test]
    fn a_jump_to_a_message_the_room_has_shows_its_newest_ones() {
        // From elsewhere, and from the messages around another event.
        let mut reading = Loading::default();
        reading.open_around();
        reading.snapshot(true);
        assert!(reading.is_around());
        for mut loading in [Loading::default(), reading] {
            loading.open_around();
            assert!(!loading.snapshot(false));
            assert!(loading.is_open() && !loading.is_around());
            // Newer ones come by themselves.
            assert_eq!(loading.start_newer(), None);
        }
    }

    #[test]
    fn a_failed_jump_is_told_until_the_user_goes_on() {
        // In a room that was open.
        let mut loading = opened();
        let visit = loading.open_around();
        assert_eq!(loading.missed(), None);
        loading.around_failed(visit, missed("$a"));
        assert_eq!(loading.missed(), Some(&missed("$a")));
        // The connection is back: the user reads something else by now.
        assert_eq!(loading.again(), Again::Nothing);
        assert!(loading.missed().is_some());
        // The next jump takes its place, also one that fails for the first one's sake.
        let next = loading.open_around();
        assert_eq!(loading.missed(), None);
        loading.around_failed(visit, missed("$a"));
        assert_eq!(loading.missed(), None);
        loading.around_failed(next, missed("$b"));
        loading.dismiss_missed();
        assert_eq!(loading.missed(), None);

        // In one that opens its newest messages instead.
        let mut loading = Loading::default();
        let visit = loading.open_around();
        loading.around_failed(visit, missed("$a"));
        loading.open(false);
        assert_eq!(loading.missed(), Some(&missed("$a")));
        // It does not stand in for the messages.
        assert_eq!(loading.body(false), Body::Placeholders);
        loading.snapshot(false);
        assert_eq!(loading.missed(), Some(&missed("$a")));
        loading.close();
        assert_eq!(loading.missed(), None);
    }

    #[test]
    fn answers_to_an_earlier_visit_change_nothing() {
        let mut loading = opened();
        let old = loading.start_older().unwrap();
        let old_open = loading.open(false);
        loading.close();
        loading.open(false);
        loading.snapshot(false);
        let new = loading.start_older().unwrap();
        assert!(!loading.older_done(old, Ok(true)));
        assert!(!loading.open_failed(old_open, String::new()));
        assert!(loading.loads_older() && !loading.reached_start());
        assert!(loading.older_done(new, Ok(false)));
    }

    #[test]
    fn a_room_of_folded_updates_is_not_loaded_to_its_start() {
        let mut loading = opened();
        let mut page = |rows| {
            let visit = loading.fill(rows)?;
            loading.older_done(visit, Ok(false)).then_some(())
        };
        assert_eq!(
            std::iter::from_fn(|| page(1)).count(),
            usize::from(FILL_PAGES)
        );
        assert_eq!(loading.page_size(), 100);
        let mut page = |rows| {
            let visit = loading.fill(rows)?;
            loading.older_done(visit, Ok(false)).then_some(())
        };
        // Nothing to see at all is another matter.
        assert!(page(0).is_some());
        loading.scrolled();
        assert_eq!(loading.page_size(), PAGINATION_BATCH);
        assert!(loading.fill(1).is_some());
    }

    #[test]
    fn a_window_that_is_full_asks_for_nothing() {
        assert_eq!(opened().fill(FULL_ROWS), None);
        assert!(opened().fill(FULL_ROWS - 1).is_some());
    }
}
