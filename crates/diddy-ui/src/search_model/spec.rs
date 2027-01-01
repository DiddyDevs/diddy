//! A term handed from the quick switcher to message search, in every order in
//! which its page is created, told about it, left or in the middle of picking
//! rooms. Filter changes also race with edits and search responses.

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
    pending: Option<u64>,
    sent: bool,
    submitted: bool,
    edited: bool,
    sent_dog: bool,
}

#[derive(Clone, Debug)]
enum SearchAction {
    Answer,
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
        let request = list
            .search("cat", Some(filter.rooms.clone()), filter.order)
            .unwrap();
        PrivateSearch {
            list,
            filter,
            pending: Some(request.generation),
            sent: false,
            submitted: false,
            edited: false,
            sent_dog: false,
        }
    }

    fn actions(&self, s: &PrivateSearch) -> Vec<SearchAction> {
        let mut actions = Vec::new();
        if s.pending.is_some() {
            actions.push(SearchAction::Answer);
        }
        if !s.filter.global {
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
        let mut room = tests::room("!dm", "Room");
        room.is_encrypted = true;
        let rooms = [room];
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
                s.list
                    .apply(s.pending.take().unwrap(), tests::page(&[], None));
                return;
            }
            SearchAction::SearchAll => s.list.change_scope(&mut s.filter, true, term, &rooms, &[]),
            SearchAction::Refresh => s.list.refresh(&s.filter, term, &rooms, &[]),
            SearchAction::Enter => {
                s.submitted = true;
                let scope = rooms_to_search(&s.filter, &rooms, &[]);
                s.list.search(term, scope, s.filter.order)
            }
        };
        s.sent_dog = request.as_ref().is_some_and(|r| r.query.term == "dog");
        s.sent = request.is_some();
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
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
