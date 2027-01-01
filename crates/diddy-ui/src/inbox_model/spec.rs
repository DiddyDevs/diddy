//! Which tab of the Invites page holds each invite, in every order in which
//! invites can come, go and be renamed, and the answers with their details can
//! arrive.
//!
//! And what the Notifications page lists, in every order in which notifications
//! can arrive and be read, and the pages it asked for can be answered while it
//! is scrolled, filtered and paged on.

use diddy_core::{InboxNotification, InviteDetails, InviteKind, InviteSummary, NotificationFeed};
use diddy_spec::{Model, Rule, check};

use super::*;

/// Room 0 is from a friend; the sender of room 1 is banned somewhere.
const ROOMS: usize = 2;
const BANNED: usize = 1;
const MOST_CHANGES: u8 = 3;

struct Sorting;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Name {
    Friendly,
    Rude,
    OtherSender,
}

#[derive(Clone, Debug)]
struct State {
    /// The invites the account has, with the name of each.
    pending: [Option<Name>; ROOMS],
    page: SortedInvites,
    /// The rooms of the requests for details not answered yet.
    requests: Vec<Vec<InviteKey>>,
    changes: u8,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    /// An invite comes, goes or is renamed.
    Change {
        room: usize,
        to: Option<Name>,
    },
    /// The page hears of the invites.
    Sync,
    Answer(usize),
}

fn room_id(room: usize) -> String {
    format!("!{room}")
}

fn summaries(pending: &[Option<Name>; ROOMS]) -> Vec<InviteSummary> {
    pending
        .iter()
        .enumerate()
        .filter_map(|(room, name)| {
            Some(InviteSummary {
                room_id: room_id(room),
                name: match (*name)? {
                    Name::Friendly | Name::OtherSender => "Friends".to_owned(),
                    Name::Rude => "shit posting".to_owned(),
                },
                avatar_url: None,
                kind: InviteKind::Room,
                inviter_id: (*name == Some(Name::OtherSender)).then(|| "@other:x".into()),
                inviter_name: None,
            })
        })
        .collect()
}

fn answer(rooms: &[InviteKey]) -> Vec<InviteDetails> {
    rooms
        .iter()
        .map(|(room, sender)| InviteDetails {
            room_id: room.clone(),
            shares_room: true,
            sender_banned: *room == room_id(BANNED) || sender.is_some(),
            ..InviteDetails::default()
        })
        .collect()
}

fn holds(page: &SortedInvites, group: InviteGroup, invite: &InviteSummary) -> bool {
    page.in_group(group).contains(&invite)
}

impl Model for Sorting {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        State {
            pending: [None; ROOMS],
            page: SortedInvites::default(),
            requests: Vec::new(),
            changes: 0,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        if s.changes < MOST_CHANGES {
            for (room, name) in s.pending.iter().enumerate() {
                actions.extend(
                    [
                        None,
                        Some(Name::Friendly),
                        Some(Name::Rude),
                        Some(Name::OtherSender),
                    ]
                    .into_iter()
                    .filter(|to| to != name)
                    .map(|to| Action::Change { room, to }),
                );
            }
        }
        if s.page.invites != summaries(&s.pending) {
            actions.push(Action::Sync);
        }
        actions.extend((0..s.requests.len()).map(Action::Answer));
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        !matches!(action, Action::Change { .. })
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Change { room, to } => {
                s.changes += 1;
                s.pending[room] = to;
            }
            Action::Sync => {
                let request = s.page.set_invites(&summaries(&s.pending));
                s.requests.extend(request);
            }
            Action::Answer(ix) => {
                let rooms = s.requests.remove(ix);
                s.page.set_details(&rooms, answer(&rooms));
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "every invite is in the tab that what is known gives it",
                "□ (i ∈ tab(g) ⇔ g = group(i, details(i)))",
                |_, s: &State| {
                    s.page.invites.iter().all(|invite| {
                        let want = invite_group(invite, s.page.details(&invite.room_id));
                        InviteGroup::ALL
                            .iter()
                            .all(|group| holds(&s.page, *group, invite) == (*group == want))
                    })
                },
            ),
            Rule::step(
                "an answer for other rooms changes nothing",
                "□ (Answer(r) ∧ r ≠ rooms ⇒ page′ = page)",
                |_, before: &State, action, after: &State| {
                    let Action::Answer(ix) = action else {
                        return true;
                    };
                    let rooms: Vec<_> = before.page.invites.iter().map(invite_key).collect();
                    before.requests[*ix] == rooms
                        || format!("{:?}", before.page) == format!("{:?}", after.page)
                },
            ),
            Rule::settled(
                "in the end names and senders decide the tabs",
                "◇□ (i ∈ spam ⇔ rude(i) ∨ banned(i)) ∧ (i ∈ primary ⇔ i ∉ spam)",
                |_, s: &State| {
                    let spam = s.page.count(InviteGroup::Spam);
                    let want = s
                        .pending
                        .iter()
                        .enumerate()
                        .filter(|(room, name)| {
                            name.is_some() && (*name != &Some(Name::Friendly) || *room == BANNED)
                        })
                        .count();
                    spam == want
                        && s.page.count(InviteGroup::Primary) + spam == summaries(&s.pending).len()
                },
            ),
            Rule::possible(
                "a rename alone moves an invite",
                "∃◇ (spam ≠ ∅ ∧ requests = ∅ ∧ rooms = {0})",
                |_, s: &State| {
                    s.requests.is_empty()
                        && s.pending == [Some(Name::Rude), None]
                        && s.page.count(InviteGroup::Spam) == 1
                },
            ),
        ]
    }
}

#[test]
fn invites_are_sorted() {
    check(&Sorting);
}

/// Notifications in a page, and on the server at the start and at most.
const PAGE: usize = 2;
const FIRST: u8 = 3;
const LAST: u8 = 5;
const ROOM: &str = "!r";

struct Keeping;

#[derive(Clone, Debug)]
struct Feed {
    /// The server has the notifications 1 to `newest`; the even ones are highlights.
    newest: u8,
    /// Those up to this one are read.
    read: u8,
    list: NotificationList,
    /// Not answered yet, each with what the server will answer.
    requests: Vec<(FeedRequest, NotificationFeed)>,
    at_top: bool,
    /// The unread counts changed, so the page is about to refresh.
    due: bool,
    /// Everything was marked as read once, here or elsewhere.
    has_read: bool,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Arrive,
    ReadElsewhere,
    MarkRead,
    Refresh,
    Answer(usize),
    LoadMore,
    Highlighted,
    /// To the top of the list, or away from it.
    Scroll,
}

/// The server's notifications under the filter, newest first.
fn on_server(s: &Feed, only_highlight: bool) -> impl Iterator<Item = u8> {
    (1..=s.newest)
        .rev()
        .filter(move |id| !only_highlight || id % 2 == 0)
}

fn number(item: &InboxNotification) -> u8 {
    item.event_id.parse().unwrap_or_default()
}

/// Sends `request`: the server answers with what it has now.
fn send(s: &mut Feed, request: FeedRequest) {
    let before: Option<u8> = request.from.as_ref().and_then(|from| from.parse().ok());
    let found: Vec<u8> = on_server(s, request.only_highlight)
        .filter(|id| before.is_none_or(|before| *id < before))
        .collect();
    let page = &found[..found.len().min(PAGE)];
    let feed = NotificationFeed {
        notifications: page
            .iter()
            .map(|id| InboxNotification {
                room_id: ROOM.into(),
                room_name: ROOM.into(),
                event_id: id.to_string(),
                sender_id: "@a:x".into(),
                sender_name: "a".into(),
                timestamp_ms: 0,
                body: diddy_core::PreviewText::Written("hi".into()),
                is_read: *id <= s.read,
                is_highlight: id % 2 == 0,
                trust: None,
            })
            .collect(),
        next_token: page
            .last()
            .filter(|_| found.len() > page.len())
            .map(u8::to_string),
    };
    s.requests.push((request, feed));
}

/// What the page lists, and what waits to be listed.
fn listed(list: &NotificationList) -> impl Iterator<Item = &InboxNotification> {
    let waiting = list
        .held
        .iter()
        .flat_map(|page| &page.notifications)
        .filter(|item| !list.seen.contains(&item.event_id));
    list.items().iter().chain(waiting)
}

impl Model for Keeping {
    type State = Feed;
    type Action = Step;

    fn start(&self) -> Feed {
        let mut s = Feed {
            newest: FIRST,
            read: 0,
            list: NotificationList::default(),
            requests: Vec::new(),
            at_top: true,
            due: false,
            has_read: false,
        };
        let request = s.list.reload(false);
        send(&mut s, request);
        s
    }

    fn actions(&self, s: &Feed) -> Vec<Step> {
        let mut actions = Vec::new();
        if s.newest < LAST {
            actions.push(Step::Arrive);
        }
        if !s.has_read && s.read < s.newest {
            actions.push(Step::ReadElsewhere);
        }
        if !s.has_read && s.list.items().iter().any(|item| !item.is_read) {
            actions.push(Step::MarkRead);
        }
        if s.due {
            actions.push(Step::Refresh);
        }
        actions.extend((0..s.requests.len()).map(Step::Answer));
        if *s.list.status() == FeedStatus::More {
            actions.push(Step::LoadMore);
        }
        if !s.list.only_highlight() {
            actions.push(Step::Highlighted);
        }
        if !s.list.items().is_empty() || !s.at_top {
            actions.push(Step::Scroll);
        }
        actions
    }

    fn must_happen(&self, action: &Step) -> bool {
        matches!(action, Step::Refresh | Step::Answer(_))
    }

    /// As `views/inbox/notifications.rs` calls the list.
    fn apply(&self, s: &mut Feed, action: &Step) {
        match *action {
            Step::Arrive => {
                s.newest += 1;
                s.due = true;
            }
            Step::ReadElsewhere => {
                s.read = s.newest;
                s.has_read = true;
                s.due = true;
            }
            Step::MarkRead => {
                s.read = s.newest;
                s.has_read = true;
                s.list.mark_room_read(ROOM);
                s.due = true;
            }
            Step::Refresh => {
                s.due = false;
                if let Some(request) = s.list.refresh() {
                    send(s, request);
                }
            }
            Step::Answer(ix) => {
                let (request, feed) = s.requests.remove(ix);
                if request.refresh {
                    s.list.apply_refresh(request.generation, Ok(feed), s.at_top);
                } else {
                    s.list.apply(request.generation, Ok(feed));
                }
                s.due |= s.list.wants_refresh();
            }
            Step::LoadMore => {
                if let Some(request) = s.list.load_more() {
                    send(s, request);
                }
            }
            Step::Highlighted => {
                let request = s.list.reload(true);
                send(s, request);
                s.at_top = true;
                s.due = false;
            }
            Step::Scroll => {
                s.at_top = !s.at_top;
                if s.at_top {
                    s.list.show_waiting();
                }
                s.due |= s.list.wants_refresh();
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "no notification twice",
                "□ ¬∃ i ≠ j: items[i] = items[j]",
                |_, s: &Feed| {
                    let ids: std::collections::BTreeSet<u8> =
                        s.list.items().iter().map(number).collect();
                    ids.len() == s.list.items().len()
                },
            ),
            Rule::always(
                "the order is the server's",
                "□ (i < j ⇒ items[i] newer than items[j])",
                |_, s: &Feed| {
                    s.list
                        .items()
                        .windows(2)
                        .all(|pair| number(&pair[0]) > number(&pair[1]))
                },
            ),
            Rule::always(
                "the list has no gaps",
                "□ (items is a run of the server's notifications)",
                |_, s: &Feed| {
                    let Some(first) = s.list.items().first().map(number) else {
                        return true;
                    };
                    on_server(s, s.list.only_highlight())
                        .skip_while(|id| *id != first)
                        .take(s.list.items().len())
                        .eq(s.list.items().iter().map(number))
                },
            ),
            Rule::always(
                "nothing waits at the top",
                "□ (at_top ⇒ waiting = 0)",
                |_, s: &Feed| !s.at_top || s.list.waiting() == 0,
            ),
            Rule::step(
                "read never becomes unread",
                "□ (read(n) ⇒ read(n)′ ∨ n ∉ listed′)",
                |_, before: &Feed, _: &Step, after: &Feed| {
                    let read: Vec<u8> = listed(&before.list)
                        .filter(|item| item.is_read)
                        .map(number)
                        .collect();
                    listed(&after.list).all(|item| item.is_read || !read.contains(&number(item)))
                },
            ),
            Rule::step(
                "an answer for another filter changes nothing",
                "□ (Answer(r) ∧ r.filter ≠ filter ⇒ list′ = list)",
                |_, before: &Feed, action: &Step, after: &Feed| {
                    let Step::Answer(ix) = action else {
                        return true;
                    };
                    before.requests[*ix].0.only_highlight == before.list.only_highlight()
                        || format!("{:?}", before.list) == format!("{:?}", after.list)
                },
            ),
            Rule::settled(
                "in the end the newest notification shows",
                "◇□ (newest = items[0] ∨ (¬at_top ∧ newest ∈ waiting))",
                |_, s: &Feed| {
                    let newest = on_server(s, s.list.only_highlight()).next();
                    s.list.items().first().map(number) == newest
                        || (!s.at_top && listed(&s.list).any(|item| Some(number(item)) == newest))
                },
            ),
            Rule::settled(
                "in the end the newest page is read as on the server",
                "◇□ (at_top ⇒ ∀ n ∈ page(server): read(n) ⇔ read_on_server(n))",
                |_, s: &Feed| {
                    !s.at_top
                        || on_server(s, s.list.only_highlight()).take(PAGE).all(|id| {
                            s.list
                                .items()
                                .iter()
                                .any(|item| number(item) == id && item.is_read == (id <= s.read))
                        })
                },
            ),
            Rule::possible(
                "new notifications wait while scrolled down",
                "∃◇ (¬at_top ∧ waiting > 0)",
                |_, s: &Feed| !s.at_top && s.list.waiting() > 0,
            ),
            // Each filter starts one list; any more are replacements.
            Rule::possible(
                "more than a page replaces the list",
                "∃◇ (generation > reloads)",
                |_, s: &Feed| s.list.generation > 1 + u64::from(s.list.only_highlight()),
            ),
        ]
    }
}

#[test]
fn notifications_are_kept_current() {
    check(&Keeping);
}
