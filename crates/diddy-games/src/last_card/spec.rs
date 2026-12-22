//! A small table in every order: what the players send is under way while others send, time
//! runs out and somebody may leave. A message is composed from what its sender sees and arrives
//! whenever it does, so it may come late, twice or after another.

use diddy_spec::{Model, Rule, check};
use serde_json::{Value, json};

use super::*;

/// Messages under way at once.
const UNDER_WAY: usize = 2;

struct Table {
    /// Their hands; player 1 starts.
    hands: &'static [&'static [&'static str]],
    draw: &'static [&'static str],
    /// Messages sent in all.
    messages: u8,
    /// Turns whose time runs out.
    timeouts: u8,
    /// Whether somebody may leave.
    leaving: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Move {
    Play(Card, bool),
    Draw,
    Pass,
    Call,
    Catch(PlayerId),
}

#[derive(Clone, Copy, Debug)]
struct Message {
    from: PlayerId,
    what: Move,
    /// The turn it was composed in.
    turn: u64,
}

impl Message {
    fn takes_a_turn(&self) -> bool {
        matches!(self.what, Move::Play(..) | Move::Draw | Move::Pass)
    }

    fn json(&self) -> Value {
        let turn = self.turn;
        match self.what {
            Move::Play(card, call) => {
                let mut action = json!({ "do": "play", "turn": turn, "card": card, "call": call });
                if card.colour().is_none() {
                    action["colour"] = json!(Colour::Teal);
                }
                action
            }
            Move::Draw => json!({ "do": "draw", "turn": turn }),
            Move::Pass => json!({ "do": "pass", "turn": turn }),
            Move::Call => json!({ "do": "call" }),
            Move::Catch(player) => json!({ "do": "catch", "player": player }),
        }
    }
}

#[derive(Clone, Debug)]
struct State {
    game: LastCard,
    now: u64,
    under_way: Vec<Message>,
    sent: u8,
    timeouts: u8,
    /// The next round has been dealt; the model ends there.
    dealt_again: bool,
    left: bool,
    /// What has happened, for the rules that show the model gets there.
    late: bool,
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Send(Message),
    Arrives(usize),
    TimeUp,
    Leave(PlayerId),
}

fn card(text: &str) -> Card {
    text.parse().unwrap()
}

fn sorted_cards(game: &LastCard) -> Vec<Card> {
    let mut all: Vec<_> = game
        .seats
        .iter()
        .flat_map(|seat| &seat.hand)
        .chain(&game.draw)
        .chain(&game.discard)
        .copied()
        .chain([game.top])
        .collect();
    all.sort_unstable();
    all
}

fn current(game: &LastCard) -> Option<PlayerId> {
    match game.phase {
        Phase::Turn { player, .. } => Some(player),
        Phase::Over { .. } => None,
    }
}

fn drawn(game: &LastCard) -> Option<Card> {
    match game.phase {
        Phase::Turn { drawn, .. } => drawn,
        Phase::Over { .. } => None,
    }
}

fn run<T>(now: u64, step: impl FnOnce(&mut Ctx<'_>) -> T) -> T {
    let mut pick = |_| 0;
    step(&mut Ctx {
        now,
        pick: &mut pick,
    })
}

/// What the players could send now, given what they see.
fn moves(game: &LastCard) -> Vec<(PlayerId, Move)> {
    let mut moves = Vec::new();
    for seat in game.playing() {
        let player = seat.player;
        if current(game) == Some(player) {
            let view = game.private(player).unwrap_or_default();
            for text in view["playable"].as_array().into_iter().flatten() {
                let held = card(text.as_str().unwrap_or_default());
                moves.push((player, Move::Play(held, false)));
                if seat.hand.len() == 2 {
                    moves.push((player, Move::Play(held, true)));
                }
            }
            // A card that goes now stands for one that went a moment ago.
            if drawn(game).is_none() {
                moves.push((player, Move::Draw));
            } else {
                moves.push((player, Move::Pass));
            }
        }
        match game.forgot {
            Some(forgot) if forgot == player => moves.push((player, Move::Call)),
            Some(forgot) => moves.push((player, Move::Catch(forgot))),
            None => {}
        }
    }
    moves
}

impl Model for Table {
    type State = State;
    type Action = Action;
    const MAX_STATES: usize = 1_000_000;

    fn start(&self) -> State {
        let players: Vec<_> = (1..).map(PlayerId).take(self.hands.len()).collect();
        let mut game = run(0, |ctx| LastCard::new(&json!({}), &players, ctx)).unwrap();
        for (seat, hand) in game.seats.iter_mut().zip(self.hands) {
            seat.hand = hand.iter().map(|text| card(text)).collect();
        }
        game.draw = self.draw.iter().map(|text| card(text)).collect();
        game.discard.clear();
        game.top = card("c7");
        game.colour = Colour::Coral;
        State {
            game,
            now: 0,
            under_way: Vec::new(),
            sent: 0,
            timeouts: 0,
            dealt_again: false,
            left: false,
            late: false,
        }
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.under_way.len()).map(Action::Arrives).collect();
        if s.dealt_again {
            return actions;
        }
        if s.sent < self.messages && s.under_way.len() < UNDER_WAY {
            let turn = s.game.turn;
            actions.extend(
                moves(&s.game)
                    .into_iter()
                    .map(|(from, what)| Action::Send(Message { from, what, turn })),
            );
        }
        let over = current(&s.game).is_none();
        if (over && s.game.seats.len() >= 2) || (!over && s.timeouts < self.timeouts) {
            actions.push(Action::TimeUp);
        }
        if self.leaving && !s.left {
            actions.extend(s.game.seats.iter().map(|seat| Action::Leave(seat.player)));
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(action, Action::Arrives(_) | Action::TimeUp)
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match *action {
            Action::Send(message) => {
                s.sent += 1;
                s.under_way.push(message);
            }
            Action::Arrives(index) => {
                let message = s.under_way.remove(index);
                s.late |= message.takes_a_turn() && message.turn != s.game.turn;
                let _ = run(s.now, |ctx| s.game.act(message.from, &message.json(), ctx));
            }
            Action::TimeUp => {
                if current(&s.game).is_none() {
                    s.dealt_again = true;
                } else {
                    s.timeouts += 1;
                }
                s.now = s.game.deadline;
                run(s.now, |ctx| s.game.tick(ctx));
            }
            Action::Leave(player) => {
                s.left = true;
                run(s.now, |ctx| s.game.leave(player, ctx));
            }
        }
    }

    fn describe(&self, s: &State, action: &Action) -> String {
        match action {
            Action::Arrives(index) => format!("arrives: {:?}", s.under_way[*index]),
            other => format!("{other:?}"),
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        let mut rules = vec![
            Rule::step(
                "no card appears or gets lost",
                "□ (¬deal ⇒ cards′ = cards)",
                |_, s: &State, _, after: &State| {
                    after.dealt_again != s.dealt_again
                        || sorted_cards(&after.game) == sorted_cards(&s.game)
                },
            ),
            Rule::step(
                "a late message never acts in a later turn",
                "□ (arrives(m) ∧ takes a turn(m) ∧ m.turn ≠ turn ⇒ table′ = table)",
                |_, s: &State, action: &Action, after: &State| match *action {
                    Action::Arrives(index) => {
                        let message = s.under_way[index];
                        !message.takes_a_turn()
                            || message.turn == s.game.turn
                            || after.game == s.game
                    }
                    _ => true,
                },
            ),
            Rule::step(
                "every turn has its own number",
                "□ (current′ ≠ current ∧ current′ ≠ none ⇒ turn′ > turn)",
                |_, s: &State, _, after: &State| {
                    let next = current(&after.game);
                    next.is_none() || next == current(&s.game) || after.game.turn > s.game.turn
                },
            ),
            Rule::step(
                "after drawing only that card can be played",
                "□ (drawn = c ∧ arrives(play d) ∧ d ≠ c ⇒ table′ = table)",
                |_, s: &State, action: &Action, after: &State| match *action {
                    Action::Arrives(index) => match (drawn(&s.game), s.under_way[index].what) {
                        (Some(just), Move::Play(played, _)) if played != just => {
                            after.game == s.game
                        }
                        _ => true,
                    },
                    _ => true,
                },
            ),
            Rule::always(
                "who has called holds one card",
                "□ (∀ p: called(p) ⇒ |hand(p)| = 1)",
                |_, s: &State| {
                    s.game
                        .seats
                        .iter()
                        .all(|seat| !seat.called || seat.hand.len() == 1)
                },
            ),
            Rule::always(
                "who can be caught holds one card and has not called",
                "□ (catch = p ⇒ |hand(p)| = 1 ∧ ¬called(p))",
                |_, s: &State| {
                    s.game.forgot.is_none_or(|player| {
                        s.game
                            .seat(player)
                            .is_some_and(|seat| seat.hand.len() == 1 && !seat.called)
                    })
                },
            ),
            Rule::step(
                "only a forgotten call is caught",
                "□ (arrives(q catches p) ∧ table′ ≠ table ⇒ catch = p ∧ p ≠ q)",
                |_, s: &State, action: &Action, after: &State| match *action {
                    Action::Arrives(index) => match s.under_way[index] {
                        Message {
                            from,
                            what: Move::Catch(player),
                            ..
                        } if after.game != s.game => {
                            s.game.forgot == Some(player) && from != player
                        }
                        _ => true,
                    },
                    _ => true,
                },
            ),
            Rule::step(
                "the next move ends the chance to catch",
                "□ (p moves ⇒ catch′ ∈ {none, p})",
                |_, s: &State, action: &Action, after: &State| {
                    let moved = match *action {
                        Action::Arrives(index) => {
                            s.under_way[index].takes_a_turn() && after.game != s.game
                        }
                        Action::TimeUp => true,
                        Action::Send(_) | Action::Leave(_) => false,
                    };
                    !moved || after.game.forgot.is_none() || after.game.forgot == current(&s.game)
                },
            ),
            Rule::settled(
                "after a result the next round is dealt",
                "◇□ (phase = over ⇒ players < 2)",
                |_, s: &State| current(&s.game).is_some() || s.game.seats.len() < 2,
            ),
            Rule::possible("a message comes late", "∃◇ late", |_, s: &State| s.late),
            Rule::possible("somebody is caught", "∃◇ caught", |_, s: &State| {
                matches!(
                    s.game.last,
                    Some(Noted {
                        event: Event::Caught { .. },
                        ..
                    })
                )
            }),
            Rule::possible(
                "a call comes after the play",
                "∃◇ called",
                |_, s: &State| {
                    matches!(
                        s.game.last,
                        Some(Noted {
                            event: Event::Called { .. },
                            ..
                        })
                    )
                },
            ),
        ];
        if self.hands.iter().any(|hand| hand.len() == 1) || self.messages > 3 {
            rules.push(Rule::possible(
                "the next round comes",
                "∃◇ dealt again",
                |_, s: &State| s.dealt_again,
            ));
        }
        rules
    }
}

#[test]
fn two_players() {
    // A reverse keeps the turn, a draw two hits, a wild card goes on anything.
    check(&Table {
        hands: &[&["cr", "c1"], &["cd", "c2"]],
        draw: &["c4", "t5", "w"],
        messages: 4,
        timeouts: 2,
        leaving: false,
    });
}

#[test]
fn three_players_one_of_whom_may_leave() {
    check(&Table {
        hands: &[&["c1", "c2"], &["c3", "a1"], &["cs"]],
        draw: &["c4", "t5"],
        messages: 3,
        timeouts: 2,
        leaving: true,
    });
}
