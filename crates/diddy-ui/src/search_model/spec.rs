//! A term handed from the quick switcher to message search, in every order in
//! which its page is created, told about it, left or in the middle of picking
//! rooms. Filter changes also race with edits, search responses and loading
//! older pages of an encrypted room's history. Its rounds follow one another
//! by themselves, and race with clicks, with the search that replaces them and
//! with the messages stored on this device, which may be out of date.

use diddy_core::HistoryPage;
use diddy_spec::{Model, Rule, check};

use super::*;

const TERMS: [&str; 2] = ["cat", "dog"];

struct Switching;

/// The message search page the workspace keeps.
#[derive(Clone, Debug)]
struct Page {
    scope: SearchScope,
    filter: SearchFilter,
    picking: Option<Vec<String>>,
    /// What it searched for because it was handed to it.
    handed: Option<&'static str>,
}

#[derive(Clone, Debug)]
struct State {
    handoff: Handoff,
    /// Whether a term still lies in the hand-off.
    waiting: bool,
    page: Option<Page>,
    /// The search the app shows.
    shown: Option<SearchScope>,
    /// GPUI has yet to tell the page about the term, and the workspace to
    /// create the page that is shown.
    told_due: bool,
    create_due: bool,
    /// The term of the last pick that no page of Home has searched.
    wanted: Option<&'static str>,
    picked: u8,
    taken_while_open: bool,
}

#[derive(Clone, Debug)]
enum Action {
    PickInSwitcher(&'static str),
    Tell,
    Create,
    Open(SearchScope),
    Leave,
    SelectRooms,
    SaveRooms,
}

fn take(s: &mut State) {
    let Some(page) = s.page.as_mut() else {
        return;
    };
    if let Some(term) = s
        .handoff
        .take(&page.scope, &mut page.filter, &mut page.picking)
    {
        let term = TERMS.into_iter().find(|t| *t == term);
        page.handed = term;
        s.waiting = false;
        if page.scope == SearchScope::Home && s.wanted == term {
            s.wanted = None;
        }
    }
}

fn space() -> SearchScope {
    SearchScope::Space("!s".into())
}

impl Model for Switching {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            handoff: Handoff::default(),
            waiting: false,
            page: None,
            shown: None,
            told_due: false,
            create_due: false,
            wanted: None,
            picked: 0,
            taken_while_open: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        // What a click set off is done before the next one, in either order.
        if s.told_due || s.create_due {
            let mut due = Vec::new();
            due.extend(s.told_due.then_some(Action::Tell));
            due.extend(s.create_due.then_some(Action::Create));
            return due;
        }
        let mut actions = vec![Action::Open(SearchScope::Home), Action::Open(space())];
        if s.picked < 2 {
            actions.extend(TERMS.map(Action::PickInSwitcher));
        }
        if let Some(page) = &s.page
            && s.shown.as_ref() == Some(&page.scope)
        {
            actions.push(Action::SelectRooms);
            if page.picking.is_some() {
                actions.push(Action::SaveRooms);
            }
        }
        actions.extend(s.shown.is_some().then_some(Action::Leave));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Tell | Action::Create)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::PickInSwitcher(term) => {
                s.picked += 1;
                s.handoff = Handoff::of((*term).to_owned());
                s.waiting = true;
                s.wanted = Some(term);
                s.shown = Some(SearchScope::Home);
                s.told_due = s.page.is_some();
                s.create_due = true;
            }
            Action::Tell => {
                s.told_due = false;
                take(s);
                s.taken_while_open |= !s.waiting;
            }
            Action::Create => {
                s.create_due = false;
                let Some(scope) = s.shown.clone() else {
                    return;
                };
                if s.page.as_ref().is_none_or(|page| page.scope != scope) {
                    let filter = SearchFilter::for_scope(&scope, &RailSelection::Home, &[], &[]);
                    s.page = Some(Page {
                        scope,
                        filter,
                        picking: None,
                        handed: None,
                    });
                    // A page that replaces the one still to be told takes it.
                    take(s);
                }
            }
            Action::Open(scope) => {
                s.shown = Some(scope.clone());
                s.create_due = true;
            }
            Action::Leave => s.shown = None,
            Action::SelectRooms => {
                if let Some(page) = s.page.as_mut() {
                    page.picking = Some(vec!["!r".into()]);
                }
            }
            Action::SaveRooms => {
                if let Some(page) = s.page.as_mut()
                    && let Some(rooms) = page.picking.take()
                {
                    page.filter.rooms = rooms;
                }
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::settled(
                "what the switcher hands over is searched by the page of Home",
                "◇□ (wanted = ∅)",
                |_, s: &State| s.wanted.is_none(),
            ),
            Rule::always(
                "only the page of Home is handed a term",
                "□ (handed ⇒ scope = Home)",
                |_, s: &State| {
                    s.page
                        .as_ref()
                        .is_none_or(|p| p.handed.is_none() || p.scope == SearchScope::Home)
                },
            ),
            Rule::step(
                "a handed term searches every room and drops the selection",
                "□ (take ⇒ global′ ∧ rooms′ = ∅ ∧ picking′ = ∅)",
                |_, s: &State, _, next: &State| {
                    !(s.waiting && !next.waiting)
                        || next.page.as_ref().is_some_and(|p| {
                            p.filter.global && p.filter.rooms.is_empty() && p.picking.is_none()
                        })
                },
            ),
            Rule::possible(
                "a page that is already there takes a term",
                "∃◇ taken_while_open",
                |_, s: &State| s.taken_while_open,
            ),
        ]
    }
}

#[test]
fn a_term_from_the_switcher_reaches_message_search() {
    check(&Switching);
}

struct Broadening;

#[derive(Clone, Debug)]
struct PrivateSearch {
    list: SearchList,
    filter: SearchFilter,
    pending: Option<SearchRequest>,
    sent: bool,
    submitted: bool,
    edited: bool,
    sent_dog: bool,
    /// A search of the encrypted room alone was sent as one for the server.
    told_server: bool,
}

/// The encrypted room of [`Broadening`].
fn private_rooms() -> [RoomSummary; 1] {
    let mut room = tests::room("!dm", "Room");
    room.is_encrypted = true;
    [room]
}

/// Sends `request`, if there is one.
fn send(s: &mut PrivateSearch, request: Option<SearchRequest>) {
    if let Some(request) = request {
        s.told_server |= request.query.rooms == ["!dm"] && !request.private;
        s.pending = Some(request);
    }
}

#[derive(Clone, Debug)]
enum SearchAction {
    Answer,
    Older,
    Edit,
    Sort,
    SearchAll,
    Refresh,
    Enter,
}

impl Model for Broadening {
    type State = PrivateSearch;
    type Action = SearchAction;

    fn start(&self) -> PrivateSearch {
        let filter = SearchFilter {
            base: SearchBase::Home,
            global: false,
            rooms: vec!["!dm".into()],
            order: SearchOrder::Recent,
        };
        let mut list = SearchList::default();
        let request = list.search(
            "cat",
            Some(filter.rooms.clone()),
            filter.order,
            &private_rooms(),
        );
        let mut s = PrivateSearch {
            list,
            filter,
            pending: None,
            sent: false,
            submitted: false,
            edited: false,
            sent_dog: false,
            told_server: false,
        };
        send(&mut s, request);
        s
    }

    fn actions(&self, s: &PrivateSearch) -> Vec<SearchAction> {
        let mut actions = Vec::new();
        if s.pending.is_some() {
            actions.push(SearchAction::Answer);
        }
        if !s.filter.global {
            if *s.list.status() == SearchStatus::More {
                actions.push(SearchAction::Older);
            }
            if !s.edited {
                actions.push(SearchAction::Edit);
            }
            if s.filter.order == SearchOrder::Recent {
                actions.push(SearchAction::Sort);
            }
            actions.push(SearchAction::SearchAll);
        } else if !s.submitted && !s.sent {
            actions.extend([SearchAction::Refresh, SearchAction::Enter]);
        }
        actions
    }

    fn must_happen(&self, action: &SearchAction) -> bool {
        matches!(action, SearchAction::Answer)
    }

    fn apply(&self, s: &mut PrivateSearch, action: &SearchAction) {
        let rooms = private_rooms();
        let term = if s.edited { "dog" } else { "cat" };
        let request = match action {
            SearchAction::Edit => {
                s.edited = true;
                return;
            }
            SearchAction::Sort => {
                s.filter.order = SearchOrder::Relevance;
                s.list.refresh(&s.filter, term, &rooms, &[])
            }
            SearchAction::Answer => {
                let request = s.pending.take().unwrap();
                // The first page says there is an older one.
                let next = request.query.next_batch.is_none().then_some("older");
                if request.private {
                    // With so many hits that the older one waits for a click.
                    let hits = next.map_or(0, |_| HISTORY_HITS);
                    let page = HistoryPage {
                        hits: (0..hits)
                            .map(|n| tests::found_at(&format!("$e{n}"), 1))
                            .collect(),
                        next: next.map(str::to_owned),
                        ..HistoryPage::default()
                    };
                    s.list.apply_history(request.generation, Ok(page));
                    let round = s.list.next_round();
                    send(s, round);
                } else {
                    s.list.apply(request.generation, tests::page(&[], next));
                }
                return;
            }
            SearchAction::Older => {
                let request = s.list.load_more();
                send(s, request);
                return;
            }
            SearchAction::SearchAll => s.list.change_scope(&mut s.filter, true, term, &rooms, &[]),
            SearchAction::Refresh => s.list.refresh(&s.filter, term, &rooms, &[]),
            SearchAction::Enter => {
                s.submitted = true;
                let scope = rooms_to_search(&s.filter, &rooms, &[]);
                s.list.search(term, scope, s.filter.order, &rooms)
            }
        };
        s.sent_dog = request.as_ref().is_some_and(|r| r.query.term == "dog");
        s.sent = request.is_some();
        send(s, request);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a private term is only ever sent in a private request",
                "□ (request ∧ rooms = {encrypted} ⇒ private)",
                |_, s: &PrivateSearch| !s.told_server,
            ),
            Rule::always(
                "filter changes never submit a draft",
                "□ (¬submitted ⇒ ¬sent_dog)",
                |_, s: &PrivateSearch| s.submitted || !s.sent_dog,
            ),
            Rule::always(
                "choosing Global replaces picked rooms",
                "□ (global ⇒ picked = ∅)",
                |_, s: &PrivateSearch| !s.filter.global || s.filter.rooms.is_empty(),
            ),
            Rule::always(
                "leaving an encrypted search waits for Enter",
                "□ (global ∧ ¬submitted ⇒ ¬sent ∧ idle)",
                |_, s: &PrivateSearch| {
                    !s.filter.global
                        || s.submitted
                        || (!s.sent && s.list.status() == &SearchStatus::Idle)
                },
            ),
        ]
    }
}

#[test]
fn private_search_scope_changes() {
    check(&Broadening);
}

/// The rounds of a private search, whose answers may still come after another one replaced it:
/// the app gives those up, but one can be on its way already.
struct Rounds;

/// Rounds it takes to the beginning of the room: more than one click reads.
const HISTORY: usize = HISTORY_ROUNDS + 2;

#[derive(Clone, Debug)]
struct Reading {
    list: SearchList,
    in_flight: Vec<SearchRequest>,
    /// The searches whose stored messages are still being looked for.
    storing: Vec<u64>,
    /// The search shown has read the round of the message deleted since.
    read_deleted: bool,
    /// Rounds asked for since the last click, and the messages listed at that time.
    asked: usize,
    listed: usize,
    /// Each happens once at most.
    full: bool,
    failed: bool,
    replaced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Round {
    /// The message of this round, and the one of the round before once more.
    One,
    /// As many more as are enough for one click.
    Full,
    Failure,
}

#[derive(Clone, Debug)]
enum RoundAction {
    /// To the request at this place in `in_flight`.
    Answer(usize, Round),
    /// The stored messages of the search at this place in `storing`.
    Stored(usize),
    Older,
    Retry,
    SearchAgain,
    Clear,
}

/// Which round `request` asks for, from 0.
fn round_of(request: &MessageSearchQuery) -> usize {
    request
        .next_batch
        .as_ref()
        .map_or(0, |token| token.parse().unwrap())
}

/// The token after round `n`; none at the beginning of the room.
fn token_after(n: usize) -> Option<String> {
    (n + 1 < HISTORY).then(|| (n + 1).to_string())
}

fn message_of(n: usize) -> SearchHit {
    tests::found_at(&format!("$r{n}"), 100 - n as u64)
}

/// The round that has the message of [`deleted`], which is not found there any more.
const DELETED_IN: usize = 1;

/// A message as it is stored: it was deleted since.
fn deleted() -> SearchHit {
    tests::found_at("$deleted", 100 - DELETED_IN as u64)
}

/// The round of a stored message that is as it was.
const STORED: usize = 4;

/// What this device has stored: also the newest message, and one that was deleted since.
fn stored() -> Vec<SearchHit> {
    vec![message_of(STORED), deleted(), message_of(0)]
}

fn answer(n: usize, round: Round) -> Result<HistoryPage, String> {
    if round == Round::Failure {
        return Err("offline".into());
    }
    let mut hits: Vec<SearchHit> = (n.saturating_sub(1)..=n).map(message_of).collect();
    if round == Round::Full {
        hits.extend((0..HISTORY_HITS).map(|i| tests::found_at(&format!("$f{i}"), 100 - n as u64)));
    }
    let mut read: HashSet<String> = hits.iter().map(|hit| hit.event_id.clone()).collect();
    if n == DELETED_IN {
        read.insert(deleted().event_id);
    }
    Ok(HistoryPage {
        hits,
        read,
        next: token_after(n),
        searched_to_ms: Some(100 - n as u64),
        unreadable: 0,
    })
}

impl Reading {
    /// Sends what a click asks for.
    fn click(&mut self, request: Option<SearchRequest>) {
        self.asked = 0;
        self.listed = self.list.hits().len();
        self.ask(request);
    }

    fn ask(&mut self, request: Option<SearchRequest>) {
        self.asked += usize::from(request.is_some());
        self.in_flight.extend(request);
    }

    fn search(&mut self) {
        let request = self.list.search(
            "cat",
            Some(vec!["!dm".into()]),
            SearchOrder::Recent,
            &private_rooms(),
        );
        // The timeline has loaded a message of the third round, but not those before.
        self.list.preview(self.list.generation, vec![message_of(2)]);
        self.storing.push(self.list.generation);
        self.read_deleted = false;
        self.click(request);
    }

    fn wanted(&self, request: &SearchRequest) -> bool {
        request.generation == self.list.generation
    }

    fn lists(&self, n: usize) -> bool {
        let message = message_of(n);
        self.list.hits().contains(&message)
    }

    /// The round that `action` answers, unless it failed or is no longer wanted.
    fn read_by(&self, action: &RoundAction) -> Option<usize> {
        match action {
            RoundAction::Answer(at, round) if *round != Round::Failure => {
                let request = &self.in_flight[*at];
                self.wanted(request).then(|| round_of(&request.query))
            }
            _ => None,
        }
    }

    fn found(&self) -> usize {
        self.list.hits().len() - self.listed
    }
}

impl Model for Rounds {
    type State = Reading;
    type Action = RoundAction;

    fn start(&self) -> Reading {
        let mut s = Reading {
            list: SearchList::default(),
            in_flight: Vec::new(),
            storing: Vec::new(),
            read_deleted: false,
            asked: 0,
            listed: 0,
            full: false,
            failed: false,
            replaced: false,
        };
        s.search();
        s
    }

    fn actions(&self, s: &Reading) -> Vec<RoundAction> {
        let mut actions = Vec::new();
        for at in 0..s.in_flight.len() {
            actions.push(RoundAction::Answer(at, Round::One));
            if !s.full {
                actions.push(RoundAction::Answer(at, Round::Full));
            }
            if !s.failed {
                actions.push(RoundAction::Answer(at, Round::Failure));
            }
        }
        actions.extend((0..s.storing.len()).map(RoundAction::Stored));
        match s.list.status() {
            SearchStatus::More => actions.push(RoundAction::Older),
            SearchStatus::Failed(_) => actions.push(RoundAction::Retry),
            _ => {}
        }
        if !s.replaced {
            actions.extend([RoundAction::SearchAgain, RoundAction::Clear]);
        }
        actions
    }

    fn must_happen(&self, action: &RoundAction) -> bool {
        matches!(action, RoundAction::Answer(..) | RoundAction::Stored(_))
    }

    fn apply(&self, s: &mut Reading, action: &RoundAction) {
        s.read_deleted |= s.read_by(action) == Some(DELETED_IN);
        match action {
            RoundAction::Answer(at, round) => {
                let request = s.in_flight.remove(*at);
                s.full |= *round == Round::Full;
                s.failed |= *round == Round::Failure;
                let page = answer(round_of(&request.query), *round);
                if s.list.apply_history(request.generation, page) {
                    let next = s.list.next_round();
                    s.ask(next);
                }
            }
            RoundAction::Stored(at) => {
                let generation = s.storing.remove(*at);
                s.list.preview(generation, stored());
            }
            RoundAction::Older => {
                let request = s.list.load_more();
                s.click(request);
            }
            RoundAction::Retry => {
                let request = s.list.retry();
                s.click(request);
            }
            RoundAction::SearchAgain => {
                s.replaced = true;
                s.search();
            }
            RoundAction::Clear => {
                s.replaced = true;
                let request = s
                    .list
                    .search("", None, SearchOrder::Recent, &private_rooms());
                s.click(request);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "a click reads five rounds at most",
                "□ (asked ≤ HISTORY_ROUNDS)",
                |_, s: &Reading| s.asked <= HISTORY_ROUNDS,
            ),
            Rule::always(
                "a search loads exactly while one round of it is on its way",
                "□ (|{r ∈ in_flight: wanted(r)}| = [loading])",
                |_, s: &Reading| {
                    let wanted = s.in_flight.iter().filter(|r| s.wanted(r)).count();
                    wanted == usize::from(*s.list.status() == SearchStatus::Loading)
                },
            ),
            Rule::always(
                "the messages are listed once and newest first",
                "□ (i < j ⇒ idᵢ ≠ idⱼ ∧ sentᵢ ≥ sentⱼ)",
                |_, s: &Reading| {
                    let hits = s.list.hits();
                    let ids: HashSet<&str> = hits.iter().map(|hit| hit.event_id.as_str()).collect();
                    ids.len() == hits.len()
                        && hits.is_sorted_by_key(|hit| Reverse(hit.timestamp_ms))
                },
            ),
            Rule::step(
                "every round lists its messages at once",
                "□ (read(n) ⇒ messageₙ ∈ hits′)",
                |_, s: &Reading, action, next: &Reading| {
                    s.read_by(action).is_none_or(|n| next.lists(n))
                },
            ),
            Rule::step(
                "stored messages are listed as soon as they are found",
                "□ (stored(r) ∧ wanted(r) ⇒ messageₛ ∈ hits′)",
                |_, s: &Reading, action, next: &Reading| {
                    let RoundAction::Stored(at) = action else {
                        return true;
                    };
                    s.storing[*at] != s.list.generation || next.lists(STORED)
                },
            ),
            Rule::step(
                "stored messages do not change where the search stands",
                "□ (stored(r) ⇒ status′ = status ∧ from′ = from ∧ searched_to′ = searched_to)",
                |_, s: &Reading, action, next: &Reading| {
                    !matches!(action, RoundAction::Stored(_))
                        || (next.list.status() == s.list.status()
                            && next.list.query == s.list.query
                            && next.list.searched_to_ms() == s.list.searched_to_ms())
                },
            ),
            Rule::always(
                "what the history has of a message counts",
                "□ (read(deleted) ⇒ deleted ∉ hits)",
                |_, s: &Reading| !s.read_deleted || !s.list.hits().contains(&deleted()),
            ),
            Rule::step(
                "the next round starts where the last one ended",
                "□ (read(n) ∧ n + 1 < HISTORY ⇒ from′ = n + 1)",
                |_, s: &Reading, action, next: &Reading| {
                    s.read_by(action)
                        .and_then(token_after)
                        .is_none_or(|token| next.list.query.next_batch == Some(token))
                },
            ),
            Rule::step(
                "the search reads on by itself until it has enough",
                "□ (read(n) ∧ ¬end′ ⇒ (loading′ ⇔ asked < 5 ∧ found′ < 20))",
                |_, s: &Reading, action, next: &Reading| {
                    s.read_by(action).and_then(token_after).is_none_or(|_| {
                        let goes_on = s.asked < HISTORY_ROUNDS && next.found() < HISTORY_HITS;
                        goes_on == (*next.list.status() == SearchStatus::Loading)
                    })
                },
            ),
            Rule::step(
                "a failed round keeps the messages and its place",
                "□ (fail ⇒ hits′ = hits ∧ from′ = from)",
                |_, s: &Reading, action, next: &Reading| {
                    !matches!(action, RoundAction::Answer(_, Round::Failure))
                        || (next.list.hits() == s.list.hits() && next.list.query == s.list.query)
                },
            ),
            Rule::step(
                "the answer to a replaced search changes nothing",
                "□ ((answer(r) ∨ stored(r)) ∧ ¬wanted(r) ⇒ list′ = list ∧ asked′ = asked)",
                |_, s: &Reading, action, next: &Reading| {
                    let wanted = match action {
                        RoundAction::Answer(at, _) => s.wanted(&s.in_flight[*at]),
                        RoundAction::Stored(at) => s.storing[*at] == s.list.generation,
                        _ => return true,
                    };
                    wanted
                        || (next.list.hits() == s.list.hits()
                            && next.list.status() == s.list.status()
                            && next.list.query == s.list.query
                            && next.asked == s.asked)
                },
            ),
            Rule::settled(
                "a private search comes to rest",
                "◇□ ¬loading",
                |_, s: &Reading| *s.list.status() != SearchStatus::Loading,
            ),
            Rule::possible(
                "a message deleted since is listed until the history gets there",
                "∃◇ (deleted ∈ hits)",
                |_, s: &Reading| s.list.hits().contains(&deleted()),
            ),
            Rule::possible(
                "a rare word waits for a click before the beginning of the room",
                "∃◇ (more ∧ asked = HISTORY_ROUNDS)",
                |_, s: &Reading| {
                    *s.list.status() == SearchStatus::More && s.asked == HISTORY_ROUNDS
                },
            ),
            Rule::possible(
                "clicks reach the beginning of the room",
                "∃◇ (end ∧ messageₙ ∈ hits for the last n)",
                |_, s: &Reading| *s.list.status() == SearchStatus::End && s.lists(HISTORY - 1),
            ),
        ]
    }
}

#[test]
fn a_private_search_reads_round_by_round() {
    check(&Rounds);
}
