//! Which tab of the Invites page holds each invite, in every order in which
//! invites can come, go and be renamed, and the answers with their details can
//! arrive.

use diddy_core::{InviteDetails, InviteKind, InviteSummary};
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
