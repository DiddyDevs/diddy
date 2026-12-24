//! The page from signing in to signing out, in every order of clicks and of
//! the server's answers, including answers for a room that was closed since.

use std::collections::BTreeSet;

use diddy_spec::{Model, Rule, check};

use super::*;

/// Two halves of the page, each with a few of each click: everything at once
/// would be too many orders to go through.
enum Page {
    /// From opening the tab to leaving it: the lock, signing in, the recovery
    /// key and signing out, with a room open at most once.
    Account,
    /// Signed in, with two rooms, one of which can disappear.
    Rooms,
}

const ROOMS: [&str; 2] = ["a", "b"];

/// Something the glue was asked for and has not answered.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Asked {
    Unlock,
    Restore,
    Login,
    /// A snapshot of an opened room; one may still be on its way after the
    /// room was closed.
    Timeline(u64),
    Page(u64),
    Recover,
}

#[derive(Clone, Debug)]
struct State {
    flow: Flow,
    asked: Vec<Asked>,
    /// The tickets whose tasks run.
    running: BTreeSet<u64>,
    composer: String,
    opens: u8,
    sends: u8,
    scrolls: u8,
    closes: u8,
    looks: u8,
    tries: u8,
    removed: bool,
    /// A message went to another room than it was typed in.
    misdirected: bool,
    /// Something was marked read that nobody saw.
    marked_unseen: bool,
    /// Something was asked for although the page was leaving.
    after_leaving: bool,
    /// A text left the drafts other than by sending it.
    sent: bool,
}

#[derive(Clone, Debug)]
enum Action {
    Answer(Asked),
    /// The answer is that it did not work (or, for the lock's, that nothing
    /// is stored).
    Fails(Asked),
    Refuse,
    Forget,
    Retry,
    Submit,
    Open(usize),
    Close,
    Type,
    Send,
    Scroll {
        by_hand: bool,
    },
    Look(bool),
    RoomGone,
    RecoveryNeeded(bool),
    RecoveryOpen,
    RecoveryClose,
    RecoverySubmit,
    SignOut,
    SignOutCancel,
    SignOutConfirm,
    SessionEnded,
}

fn text_for(room: &str) -> String {
    format!("for {room}")
}

impl State {
    fn handle(&mut self, event: Event) {
        let leaving = self.flow.phase == Phase::Leaving;
        let effects = self.flow.on(event);
        self.after_leaving |= leaving && !effects.is_empty();
        for effect in effects {
            match effect {
                Effect::Unlock => self.asked.push(Asked::Unlock),
                Effect::Restore => self.asked.push(Asked::Restore),
                Effect::Login { .. } => self.asked.push(Asked::Login),
                Effect::OpenRoom { ticket, .. } => {
                    self.running.insert(ticket);
                    self.asked.push(Asked::Timeline(ticket));
                }
                Effect::CloseRoom { ticket } => {
                    self.running.remove(&ticket);
                }
                Effect::Paginate { ticket } => self.asked.push(Asked::Page(ticket)),
                Effect::Send { room, text, .. } => {
                    self.misdirected |= text != text_for(&room);
                    self.sent = true;
                }
                Effect::MarkRead { .. } => {
                    self.marked_unseen |= self.flow.session().is_none_or(|s| !s.looking);
                }
                Effect::Compose(text) => self.composer = text,
                Effect::Recover(_) => self.asked.push(Asked::Recover),
                Effect::Leave { .. } => {}
            }
        }
    }

    fn open(&self) -> Option<&Open> {
        self.flow.open()
    }

    /// Whether an answer is for a room that is no longer the open one.
    fn stale(&self, answer: &Action) -> bool {
        let ticket = match answer {
            Action::Answer(Asked::Timeline(ticket) | Asked::Page(ticket))
            | Action::Fails(Asked::Page(ticket)) => *ticket,
            _ => return false,
        };
        self.open().is_none_or(|open| open.ticket != ticket)
    }
}

impl Model for Page {
    type State = State;
    type Action = Action;

    const MAX_STATES: usize = 2_000_000;

    fn start(&self) -> State {
        let (mut flow, _) = Flow::start();
        let mut asked = vec![Asked::Unlock];
        if matches!(self, Page::Rooms) {
            flow.on(Event::Unlocked {
                stored: true,
                ended: false,
            });
            flow.on(Event::Restored);
            asked.clear();
        }
        State {
            flow,
            asked,
            running: BTreeSet::new(),
            composer: String::new(),
            opens: 0,
            sends: 0,
            scrolls: 0,
            closes: 0,
            looks: 0,
            tries: 0,
            removed: false,
            misdirected: false,
            marked_unseen: false,
            after_leaving: false,
            sent: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<Action> = s.asked.iter().cloned().map(Action::Answer).collect();
        for asked in &s.asked {
            match asked {
                Asked::Unlock if s.tries < 2 => {
                    actions.push(Action::Refuse);
                    actions.push(Action::Fails(asked.clone()));
                }
                // A snapshot only ever arrives.
                Asked::Unlock | Asked::Timeline(_) => {}
                _ => actions.push(Action::Fails(asked.clone())),
            }
        }
        match &s.flow.phase {
            Phase::Blocked if s.tries < 2 => actions.push(Action::Retry),
            Phase::Broken(_) => actions.push(Action::Forget),
            Phase::SignedOut { .. } if s.tries < 2 => actions.push(Action::Submit),
            Phase::SignedIn(session) => {
                let rooms = matches!(self, Page::Rooms);
                if s.opens < if rooms { 3 } else { 1 } {
                    actions.extend(
                        (0..ROOMS.len())
                            .filter(|&room| !(s.removed && room == 1))
                            .map(Action::Open),
                    );
                }
                if rooms {
                    if let Some(open) = &session.open {
                        if s.closes < 1 {
                            actions.push(Action::Close);
                        }
                        if s.composer.is_empty() && s.sends < 1 {
                            actions.push(Action::Type);
                        }
                        if !s.composer.is_empty() && s.sends < 2 {
                            actions.push(Action::Send);
                        }
                        if s.scrolls < 2 && !open.loading {
                            actions.extend([true, false].map(|by_hand| Action::Scroll { by_hand }));
                        }
                    }
                    if s.looks < 2 {
                        actions.push(Action::Look(!session.looking));
                    }
                    if !s.removed {
                        actions.push(Action::RoomGone);
                    }
                    return actions;
                }
                actions.push(Action::RecoveryNeeded(!session.needs_recovery));
                match &session.recovery {
                    None if session.needs_recovery => actions.push(Action::RecoveryOpen),
                    Some(_) => {
                        actions.push(Action::RecoveryClose);
                        // Two under way already breaks the rule.
                        if s.asked.iter().filter(|&a| *a == Asked::Recover).count() < 2 {
                            actions.push(Action::RecoverySubmit);
                        }
                    }
                    None => {}
                }
                if session.confirming {
                    actions.push(Action::SignOutConfirm);
                    actions.push(Action::SignOutCancel);
                } else {
                    actions.push(Action::SignOut);
                }
                actions.push(Action::SessionEnded);
            }
            _ => {}
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Answer(_))
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let answered = |s: &mut State, asked: &Asked| {
            if let Some(at) = s.asked.iter().position(|other| other == asked) {
                s.asked.remove(at);
            }
        };
        let event = match action {
            Action::Answer(asked) => {
                answered(s, asked);
                match asked {
                    Asked::Unlock => Event::Unlocked {
                        stored: true,
                        ended: false,
                    },
                    Asked::Restore => Event::Restored,
                    Asked::Login => Event::LoggedIn,
                    Asked::Timeline(ticket) => Event::Timeline { ticket: *ticket },
                    Asked::Page(ticket) => Event::PageDone {
                        ticket: *ticket,
                        reached_start: true,
                        failed: false,
                    },
                    Asked::Recover => Event::Recovered(Ok(())),
                }
            }
            Action::Refuse => {
                answered(s, &Asked::Unlock);
                s.tries += 1;
                Event::Refused
            }
            Action::Fails(asked) => {
                answered(s, asked);
                match asked {
                    Asked::Unlock => {
                        s.tries += 1;
                        Event::Unlocked {
                            stored: false,
                            ended: true,
                        }
                    }
                    Asked::Restore => Event::RestoreFailed("broken".into()),
                    Asked::Login => Event::LoginFailed("M_FORBIDDEN".into()),
                    Asked::Page(ticket) => Event::PageDone {
                        ticket: *ticket,
                        reached_start: false,
                        failed: true,
                    },
                    Asked::Recover => Event::Recovered(Err("wrong".into())),
                    Asked::Timeline(_) => return,
                }
            }
            Action::Forget => Event::Forget,
            Action::Retry => Event::Retry,
            Action::Submit => {
                s.tries += 1;
                Event::LoginSubmitted {
                    server: "example.org".into(),
                    username: "alex".into(),
                    password: Secret("pw".into()),
                }
            }
            Action::Open(room) => {
                s.opens += 1;
                Event::Open(ROOMS[*room].into())
            }
            Action::Close => {
                s.closes += 1;
                Event::Close
            }
            Action::Type => {
                let Some(open) = s.open() else { return };
                s.composer = text_for(&open.room);
                Event::Typed(s.composer.clone())
            }
            Action::Send => {
                s.sends += 1;
                Event::Send(s.composer.clone())
            }
            Action::Scroll { by_hand } => {
                s.scrolls += 1;
                Event::PageWanted { scrolled: *by_hand }
            }
            Action::Look(looking) => {
                s.looks += 1;
                Event::Looking(*looking)
            }
            Action::RoomGone => {
                s.removed = true;
                Event::Rooms(BTreeSet::from([ROOMS[0].to_owned()]))
            }
            Action::RecoveryNeeded(needed) => Event::NeedsRecovery(*needed),
            Action::RecoveryOpen => Event::RecoveryOpened,
            Action::RecoveryClose => Event::RecoveryClosed,
            Action::RecoverySubmit => Event::RecoverySubmitted(Secret("a key".into())),
            Action::SignOut => Event::SignOutClicked,
            Action::SignOutCancel => Event::SignOutCancelled,
            Action::SignOutConfirm => Event::SignOutConfirmed,
            Action::SessionEnded => Event::SessionEnded,
        };
        s.handle(event);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "only the open room's tasks run",
                "□ running = {open.ticket}",
                |_, s: &State| {
                    s.running
                        .iter()
                        .copied()
                        .eq(s.open().map(|open| open.ticket))
                },
            ),
            Rule::step(
                "an answer for a closed room changes nothing",
                "□ (stale answer ⇒ flow′ = flow)",
                |_, before: &State, action, after: &State| {
                    !before.stale(action)
                        || format!("{:?}", before.flow) == format!("{:?}", after.flow)
                },
            ),
            Rule::always(
                "older messages are asked for once at a time",
                "□ |pages under way for the open room| ≤ 1, and paging says so",
                |_, s: &State| {
                    s.open().is_none_or(|open| {
                        let under_way = s
                            .asked
                            .iter()
                            .filter(|&asked| *asked == Asked::Page(open.ticket))
                            .count();
                        under_way == usize::from(open.paging)
                    })
                },
            ),
            Rule::always(
                "a message goes to the room it was typed in",
                "□ ¬misdirected",
                |_, s: &State| !s.misdirected,
            ),
            Rule::always(
                "the composer holds the open room's draft",
                "□ (open ⇒ composer = drafts[open])",
                |_, s: &State| {
                    let (Some(session), Some(open)) = (s.flow.session(), s.open()) else {
                        return true;
                    };
                    s.composer == session.drafts.get(&open.room).cloned().unwrap_or_default()
                },
            ),
            Rule::step(
                "typed text is only given up by sending it",
                "□ (a draft goes ⇒ it was sent)",
                |_, before: &State, action, after: &State| {
                    let (Some(old), Some(new)) = (before.flow.session(), after.flow.session())
                    else {
                        return true;
                    };
                    old.drafts.keys().all(|room| new.drafts.contains_key(room))
                        || matches!(action, Action::Send)
                },
            ),
            Rule::always(
                "only what is seen is marked read",
                "□ (mark read ⇒ looking)",
                |_, s: &State| !s.marked_unseen,
            ),
            Rule::always(
                "one recovery key is tried at a time",
                "□ |recovery under way| ≤ 1, and the form says busy",
                |_, s: &State| {
                    let under_way = s.asked.iter().filter(|&a| *a == Asked::Recover).count();
                    let busy = s
                        .flow
                        .session()
                        .and_then(|session| session.recovery.as_ref())
                        .is_some_and(|form| form.busy);
                    // Signing out leaves the answer behind.
                    under_way == usize::from(busy) || s.flow.session().is_none()
                },
            ),
            Rule::always(
                "nothing is asked for while leaving",
                "□ ¬(effects after Leave)",
                |_, s: &State| !s.after_leaving,
            ),
            Rule::settled(
                "nothing is left loading",
                "◇□ ¬(starting ∨ signing in ∨ loading ∨ paging ∨ busy)",
                |_, s: &State| match &s.flow.phase {
                    Phase::Starting | Phase::SigningIn { .. } => false,
                    Phase::SignedIn(session) => {
                        session
                            .open
                            .as_ref()
                            .is_none_or(|open| !open.loading && !open.paging)
                            && session.recovery.as_ref().is_none_or(|form| !form.busy)
                    }
                    _ => true,
                },
            ),
            match self {
                Page::Rooms => Rule::possible(
                    "a message is sent from a room read to its start",
                    "∃◇ (sent ∧ reached)",
                    |_, s: &State| s.sent && s.open().is_some_and(|open| open.reached_start),
                ),
                Page::Account => Rule::possible(
                    "a second try signs in",
                    "∃◇ (tried twice ∧ signed in)",
                    |_, s: &State| s.tries == 2 && s.flow.session().is_some(),
                ),
            },
        ]
    }
}

#[test]
fn every_order_of_signing_in_and_out() {
    check(&Page::Account);
}

#[test]
fn every_order_in_the_rooms() {
    check(&Page::Rooms);
}
