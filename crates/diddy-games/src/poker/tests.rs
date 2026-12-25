use serde_json::{Value, json};

use super::*;
use crate::cards::{Card, Deck};
use crate::game::{GameKind, create};

/// The cards for the next deal: the hole cards by seat, then the board. What is not named
/// follows in any order.
fn stacked(holes: &[&str], board: &str) -> Vec<Card> {
    holes
        .iter()
        .chain([&board])
        .flat_map(|text| text.split_whitespace())
        .map(|card| card.parse().expect(card))
        .collect()
}

/// The picks with which shuffling a new deck puts `top` first.
fn picks_for(top: &[Card]) -> Vec<usize> {
    let mut deck = Deck::new(1);
    let mut cards: Vec<Card> = std::iter::from_fn(|| deck.deal()).collect();
    let mut target = top.to_vec();
    target.extend(cards.iter().filter(|card| !top.contains(card)));
    let mut picks = Vec::new();
    for last in (1..cards.len()).rev() {
        let from = cards
            .iter()
            .position(|&card| card == target[last])
            .expect("every card once");
        cards.swap(last, from);
        picks.push(from);
    }
    picks
}

/// A table as the host runs it, with the clock and the cards in the hand of the test.
struct Bench {
    game: Poker,
    now: u64,
    picks: std::collections::VecDeque<usize>,
}

const P: [PlayerId; 9] = [
    PlayerId(0),
    PlayerId(1),
    PlayerId(2),
    PlayerId(3),
    PlayerId(4),
    PlayerId(5),
    PlayerId(6),
    PlayerId(7),
    PlayerId(8),
];

impl Bench {
    /// One seat for each stack, player 0 first; blinds 5 and 10; dealt with these cards.
    fn with(stacks: &[u64], holes: &[&str], board: &str) -> Self {
        let options = Options::default();
        let mut table = Table::seated(options, &P[..stacks.len()]);
        for (seat, &stack) in table.seats.iter_mut().zip(stacks) {
            seat.stack = Chips(stack);
        }
        let mut bench = Self {
            game: Poker(table),
            now: 1_000,
            picks: picks_for(&stacked(holes, board)).into(),
        };
        bench.ctx(|game, ctx| game.0.deal(ctx));
        bench
    }

    /// `count` players with 1000 chips each.
    fn new(count: usize) -> Self {
        Self::with(&vec![1_000; count], &[], "")
    }

    fn ctx<T>(&mut self, run: impl FnOnce(&mut Poker, &mut Ctx<'_>) -> T) -> T {
        let picks = &mut self.picks;
        let mut pick = |n: usize| picks.pop_front().unwrap_or(n - 1);
        let mut ctx = Ctx {
            now: self.now,
            pick: &mut pick,
        };
        run(&mut self.game, &mut ctx)
    }

    fn act(&mut self, player: usize, mut action: Value) -> Result<(), Refusal> {
        if action.get("turn").is_none() && action["do"] != "rebuy" {
            action["turn"] = json!(self.game.0.turn);
        }
        let before = format!("{:?}", self.game.0);
        let result = self.ctx(|game, ctx| game.act(P[player], &action, ctx));
        if result.is_err() {
            assert_eq!(
                format!("{:?}", self.game.0),
                before,
                "refused, so unchanged"
            );
        }
        result
    }

    /// The moves of the players whose turn it is, one after the other.
    fn play(&mut self, moves: &[(usize, &str)]) {
        for &(player, text) in moves {
            assert_eq!(self.to_act(), Some(player), "turn before {text}");
            let mut words = text.split(' ');
            let mut action = json!({ "do": words.next() });
            if let Some(to) = words.next() {
                action["to"] = json!(to.parse::<u64>().expect("amount"));
            }
            assert_eq!(self.act(player, action), Ok(()), "{player} {text}");
        }
    }

    fn refused(&mut self, player: usize, action: Value) -> Refusal {
        self.act(player, action).expect_err("refused")
    }

    fn tick(&mut self) -> bool {
        self.ctx(|game, ctx| game.tick(ctx))
    }

    fn next_hand(&mut self, holes: &[&str], board: &str) {
        assert_eq!(self.view()["state"], "over");
        self.picks = picks_for(&stacked(holes, board)).into();
        self.now += table::PAUSE_MS;
        assert!(self.tick());
    }

    fn join(&mut self, player: usize) -> Result<(), Refusal> {
        self.ctx(|game, ctx| game.join(P[player], ctx))
    }

    fn leave(&mut self, player: usize) {
        self.ctx(|game, ctx| game.leave(P[player], ctx));
    }

    fn view(&self) -> Value {
        self.game.public()
    }

    fn to_act(&self) -> Option<usize> {
        self.view()["to_act"]["player"]
            .as_u64()
            .map(|player| player as usize)
    }

    fn stacks(&self) -> Vec<u64> {
        self.game.0.seats.iter().map(|seat| seat.stack.0).collect()
    }

    /// Button, small blind, big blind.
    fn positions(&self) -> [u64; 3] {
        let view = self.view();
        ["button", "small_blind", "big_blind"].map(|key| view[key].as_u64().expect(key))
    }

    /// Who shows, and with which category.
    fn shown(&self) -> Vec<(u64, String)> {
        let view = self.view();
        let shown = view["result"]["shown"].as_array().expect("a result");
        shown
            .iter()
            .map(|hand| {
                let category = hand["category"].as_str().expect("category");
                (hand["player"].as_u64().expect("player"), category.into())
            })
            .collect()
    }

    /// Ends the hand with everybody folding.
    fn fold_round(&mut self) {
        while let Some(player) = self.to_act() {
            assert_eq!(self.act(player, json!({ "do": "fold" })), Ok(()));
        }
    }
}

#[test]
fn options() {
    assert_eq!(Options::read(&json!(null)), Ok(Options::default()));
    assert_eq!(Options::read(&json!({})), Ok(Options::default()));
    let chosen = json!({ "stack": 200, "small_blind": 2, "big_blind": 4, "move_seconds": 60 });
    assert_eq!(
        Options::read(&chosen),
        Ok(Options {
            stack: 200,
            small_blind: 2,
            big_blind: 4,
            move_seconds: 60
        })
    );
    for fine in [
        json!({ "stack": 10, "small_blind": 1, "big_blind": 1 }),
        json!({ "stack": 1_000_000, "small_blind": 500_000, "big_blind": 500_000 }),
        json!({ "move_seconds": 5 }),
        json!({ "move_seconds": 600 }),
        json!({ "stack": 20 }),
    ] {
        assert!(Options::read(&fine).is_ok(), "{fine}");
    }
    for junk in [
        json!([1000, 5, 10, 30]),
        json!(7),
        json!("poker"),
        json!({ "stacks": 100 }),
        json!({ "stack": "100" }),
        json!({ "stack": -1 }),
        json!({ "stack": 1.5 }),
        json!({ "stack": 9, "small_blind": 1, "big_blind": 1 }),
        json!({ "stack": 1_000_001 }),
        json!({ "stack": 19 }),
        json!({ "small_blind": 0 }),
        json!({ "small_blind": 11 }),
        json!({ "big_blind": 501 }),
        json!({ "big_blind": 0, "small_blind": 0 }),
        json!({ "move_seconds": 4 }),
        json!({ "move_seconds": 601 }),
        json!({ "move_seconds": u64::MAX }),
    ] {
        assert_eq!(Options::read(&junk), Err(Refusal::BadOptions), "{junk}");
    }
}

#[test]
fn a_table_opens_with_a_hand() {
    let mut pick = |_| 0;
    let mut ctx = Ctx {
        now: 500,
        pick: &mut pick,
    };
    let mut game = create(GameKind::Poker, &json!({}), &P[..3], &mut ctx).expect("a table");
    let view = game.public();
    assert_eq!(view["hand"], 1);
    assert_eq!(view["state"], "preflop");
    assert_eq!(view["board"], json!([]));
    assert_eq!(view["bet"], 10);
    assert_eq!(view["pot"], 15);
    assert_eq!(view["pots"], json!([]));
    assert_eq!(view["next_hand_at"], Value::Null);
    assert_eq!(view["result"], Value::Null);
    assert_eq!(
        view["to_act"],
        json!({ "player": 0, "deadline": 30_500, "to_call": 10, "min_raise_to": 20,
                "max_raise_to": 1000, "can_all_in": true })
    );
    assert_eq!(
        view["seats"][2],
        json!({ "player": 2, "stack": 990, "bet": 10, "state": "playing", "has_cards": true,
                "can_rebuy": false })
    );
    let hand = game.private(P[2]).expect("cards");
    assert_eq!(hand["hand"], 1);
    assert_eq!(hand["cards"].as_array().map(Vec::len), Some(2));
    assert_eq!(game.private(P[5]), None);
    assert!(!game.tick(&mut ctx));

    let options = json!({ "stack": 5 });
    let refused = create(GameKind::Poker, &options, &P[..2], &mut ctx).err();
    assert_eq!(refused, Some(Refusal::BadOptions));
}

#[test]
fn every_street_in_turn() {
    let mut bench = Bench::with(&[1_000; 3], &["As Ah", "Ks Kh", "Qs Qh"], "2c 3d 7h 8s 9c");
    assert_eq!(bench.positions(), [0, 1, 2]);
    bench.play(&[(0, "call"), (1, "call"), (2, "check")]);
    let view = bench.view();
    assert_eq!(view["state"], "flop");
    assert_eq!(view["board"], json!(["2c", "3d", "7h"]));
    assert_eq!(
        view["pots"],
        json!([{ "amount": 30, "players": [0, 1, 2] }])
    );
    assert_eq!(view["to_act"]["min_raise_to"], 10);
    // Left of the button first from now on.
    bench.play(&[(1, "check"), (2, "bet 20"), (0, "call"), (1, "fold")]);
    assert_eq!(bench.view()["state"], "turn");
    bench.play(&[(2, "check"), (0, "check")]);
    assert_eq!(bench.view()["state"], "river");
    bench.play(&[(2, "check"), (0, "check")]);
    let view = bench.view();
    assert_eq!(view["state"], "over");
    assert_eq!(view["board"], json!(["2c", "3d", "7h", "8s", "9c"]));
    assert_eq!(view["to_act"], Value::Null);
    assert_eq!(
        view["result"]["pots"],
        json!([{ "amount": 70, "players": [0, 2],
                 "winners": [{ "player": 0, "amount": 70 }] }])
    );
    // Player 2 shows first and player 0 has better: both are seen.
    assert_eq!(bench.shown(), [(2, "pair".into()), (0, "pair".into())]);
    assert_eq!(
        view["result"]["shown"][1],
        json!({ "player": 0, "cards": ["As", "Ah"], "category": "pair",
                "best": ["As", "Ah", "9c", "8s", "7h"] })
    );
    assert_eq!(bench.stacks(), [1_040, 990, 970]);
    assert_eq!(view["next_hand_at"], 1_000 + table::PAUSE_MS);
    assert!(!bench.tick());
    bench.next_hand(&[], "");
    assert_eq!(bench.view()["hand"], 2);
    assert_eq!(bench.view()["result"], Value::Null);
}

#[test]
fn heads_up_the_button_posts_the_small_blind() {
    let mut bench = Bench::new(2);
    assert_eq!(bench.positions(), [0, 0, 1]);
    assert_eq!(bench.stacks(), [995, 990]);
    // The button acts first before the flop, last after it.
    bench.play(&[(0, "call"), (1, "check")]);
    bench.play(&[(1, "check"), (0, "check")]);
    bench.play(&[(1, "check"), (0, "check")]);
    bench.play(&[(1, "check"), (0, "check")]);
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [1, 1, 0]);
    bench.play(&[(1, "fold")]);
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [0, 0, 1]);
}

#[test]
fn button_and_blinds_go_round() {
    let mut bench = Bench::new(4);
    let mut seen = Vec::new();
    for _ in 0..5 {
        seen.push(bench.positions());
        bench.fold_round();
        bench.next_hand(&[], "");
    }
    assert_eq!(
        seen,
        [[0, 1, 2], [1, 2, 3], [2, 3, 0], [3, 0, 1], [0, 1, 2]]
    );
}

/// The big blind goes on by one player, whoever comes or goes.
#[test]
fn blinds_when_players_come_and_go() {
    // The one who would be next leaves.
    let mut bench = Bench::new(4);
    bench.fold_round();
    bench.leave(3);
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [1, 2, 0]);

    // The big blind leaves.
    let mut bench = Bench::new(4);
    bench.fold_round();
    bench.leave(2);
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [0, 1, 3]);

    // The big blind sits first and leaves, during the hand.
    let mut bench = Bench::new(4);
    bench.fold_round();
    bench.next_hand(&[], "");
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [2, 3, 0]);
    bench.leave(0);
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [2, 3, 1]);

    // Somebody sits down behind the big blind and posts next.
    let mut bench = Bench::new(3);
    assert_eq!(bench.join(3), Ok(()));
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [1, 2, 3]);

    // Three become two: the one who just paid the big blind does not pay it again.
    let mut bench = Bench::new(3);
    bench.fold_round();
    bench.leave(0);
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [2, 2, 1]);

    // Two become three.
    let mut bench = Bench::new(2);
    bench.join(2).expect("a seat");
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.positions(), [0, 1, 2]);
}

#[test]
fn a_broke_player_is_skipped_and_may_buy_again() {
    let holes = ["2c 7d", "As Ah", "Ks Kh"];
    let mut bench = Bench::with(&[10, 1_000, 1_000], &holes, "3d 4h 8s 9c Td");
    assert_eq!(
        bench.refused(0, json!({ "do": "rebuy" })),
        Refusal::NotAllowed
    );
    bench.play(&[(0, "call"), (1, "call"), (2, "check")]);
    // All-in players cannot buy chips in the middle of their hand.
    assert_eq!(bench.view()["seats"][0]["state"], "all_in");
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], false);
    assert_eq!(
        bench.refused(0, json!({ "do": "rebuy" })),
        Refusal::NotAllowed
    );
    for _ in 0..3 {
        bench.play(&[(1, "check"), (2, "check")]);
    }
    assert_eq!(bench.view()["seats"][0]["state"], "out");
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], true);
    bench.next_hand(&[], "");
    // Heads-up now, and the one who just paid the big blind does not pay it again.
    assert_eq!(bench.positions(), [2, 2, 1]);
    assert_eq!(bench.view()["seats"][0]["state"], "out");
    assert_eq!(bench.view()["seats"][0]["has_cards"], false);
    assert_eq!(bench.game.private(P[0]), None);
    // Not in this hand, so chips may be bought while it runs; they play from the next one.
    assert_eq!(bench.act(0, json!({ "do": "rebuy" })), Ok(()));
    assert_eq!(bench.view()["seats"][0]["state"], "waiting");
    assert_eq!(bench.view()["seats"][0]["stack"], 1_000);
    assert_eq!(
        bench.refused(0, json!({ "do": "rebuy" })),
        Refusal::NotAllowed
    );
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.view()["seats"][0]["has_cards"], true);
}

#[test]
fn one_player_with_chips_waits() {
    let mut bench = Bench::with(&[1_000, 1_000], &["As Ah", "2c 7d"], "Ks Kh 8d 4c 3s");
    bench.play(&[(0, "all_in"), (1, "call")]);
    assert_eq!(bench.stacks(), [2_000, 0]);
    assert_eq!(bench.view()["next_hand_at"], Value::Null);
    bench.now += 60_000;
    assert!(!bench.tick());
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.act(1, json!({ "do": "rebuy" })), Ok(()));
    assert!(bench.view()["next_hand_at"].is_u64());
    assert!(bench.tick());
    assert_eq!(bench.view()["hand"], 2);

    // The same when the other one leaves, until somebody joins.
    let mut bench = Bench::new(2);
    bench.leave(1);
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.stacks(), [1_010]);
    bench.now += table::PAUSE_MS;
    assert!(!bench.tick());
    bench.join(4).expect("a seat");
    assert_eq!(bench.view()["seats"][1]["state"], "waiting");
    assert!(bench.tick());

    // Everybody gone: nothing to do.
    let mut bench = Bench::new(2);
    bench.leave(0);
    bench.leave(1);
    bench.now += 60_000;
    assert!(!bench.tick());
    assert_eq!(bench.view()["seats"], json!([]));
    bench.join(2).expect("a seat");
    bench.join(3).expect("a seat");
    assert!(bench.tick());
}

#[test]
fn moves_that_are_not_allowed() {
    let mut bench = Bench::new(3);
    use Refusal::*;
    for (action, refusal) in [
        (json!({ "do": "check" }), NotAllowed),
        (json!({ "do": "bet", "to": 50 }), NotAllowed),
        (json!({ "do": "raise", "to": 19 }), BetTooSmall),
        (json!({ "do": "raise", "to": 10 }), BetTooSmall),
        (json!({ "do": "raise", "to": 0 }), BetTooSmall),
        (json!({ "do": "raise", "to": 1_001 }), NotEnoughChips),
        (json!({ "do": "raise", "to": u64::MAX }), NotEnoughChips),
    ] {
        assert_eq!(bench.refused(0, action.clone()), refusal, "{action}");
    }
    bench.play(&[(0, "call"), (1, "call"), (2, "check")]);
    // On the flop there is no bet yet.
    for (action, refusal) in [
        (json!({ "do": "call" }), NotAllowed),
        (json!({ "do": "raise", "to": 50 }), NotAllowed),
        (json!({ "do": "bet", "to": 9 }), BetTooSmall),
        (json!({ "do": "bet", "to": 0 }), BetTooSmall),
        (json!({ "do": "bet", "to": 991 }), NotEnoughChips),
    ] {
        assert_eq!(bench.refused(1, action.clone()), refusal, "{action}");
    }
}

#[test]
fn messages_from_other_clients() {
    let mut bench = Bench::new(3);
    let turn = bench.view()["turn"].as_u64().expect("turn");
    for junk in [
        json!(null),
        json!([]),
        json!(["fold", 1]),
        json!("fold"),
        json!({}),
        json!({ "do": "fold" }),
        json!({ "do": "dance", "turn": turn }),
        json!({ "do": "fold", "turn": -1 }),
        json!({ "do": "fold", "turn": "1" }),
        json!({ "do": "raise", "turn": turn }),
        json!({ "do": "raise", "turn": turn, "to": 40.5 }),
        json!({ "do": "raise", "turn": turn, "to": -40 }),
    ] {
        let result = bench.ctx(|game, ctx| game.act(P[0], &junk, ctx));
        assert_eq!(result, Err(Refusal::BadAction), "{junk}");
    }
    let fold = json!({ "do": "fold" });
    assert_eq!(bench.refused(7, fold.clone()), Refusal::NotSeated);
    assert_eq!(bench.refused(1, fold), Refusal::NotYourTurn);
    for other in [turn - 1, turn + 1] {
        let late = json!({ "do": "fold", "turn": other });
        assert_eq!(bench.refused(0, late), Refusal::NotYourTurn);
    }
    // The time runs out; the message made for that turn comes afterwards.
    bench.now += 30_000;
    assert!(bench.tick());
    bench.play(&[(1, "call")]);
    bench.play(&[(2, "raise 20")]);
    assert_eq!(bench.to_act(), Some(1));
    let late = json!({ "do": "fold", "turn": turn + 1 });
    assert_eq!(bench.refused(1, late), Refusal::NotYourTurn);
}

#[test]
fn time_limit_checks_or_folds() {
    let mut bench = Bench::new(3);
    bench.now += 29_999;
    assert!(!bench.tick());
    bench.now += 1;
    assert!(bench.tick());
    assert_eq!(bench.view()["seats"][0]["state"], "folded");
    assert_eq!(bench.view()["to_act"]["deadline"], 61_000);
    bench.play(&[(1, "call")]);
    // The big blind can check.
    bench.now += 30_000;
    assert!(bench.tick());
    assert_eq!(bench.view()["state"], "flop");
    assert_eq!(bench.view()["seats"][2]["state"], "playing");
}

#[test]
fn the_big_blind_has_its_option() {
    let mut bench = Bench::new(3);
    bench.play(&[(0, "call"), (1, "call")]);
    let to_act = bench.view()["to_act"].clone();
    assert_eq!(to_act["player"], 2);
    assert_eq!(to_act["to_call"], 0);
    assert_eq!(to_act["min_raise_to"], 20);
    assert_eq!(
        bench.refused(2, json!({ "do": "bet", "to": 30 })),
        Refusal::NotAllowed
    );
    bench.play(&[(2, "raise 30"), (0, "call"), (1, "call")]);
    assert_eq!(bench.view()["state"], "flop");
    assert_eq!(bench.view()["pot"], 90);
}

#[test]
fn a_raise_adds_at_least_the_last_full_one() {
    let mut bench = Bench::new(3);
    bench.play(&[(0, "raise 35")]);
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 60);
    bench.play(&[(1, "raise 100")]);
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 165);
    assert_eq!(
        bench.refused(2, json!({ "do": "raise", "to": 164 })),
        Refusal::BetTooSmall
    );
    bench.play(&[(2, "raise 165"), (0, "call"), (1, "call")]);
    // A new street starts again with the big blind.
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 10);
    bench.play(&[(1, "bet 40")]);
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 80);
}

#[test]
fn a_short_all_in_does_not_reopen_the_betting() {
    // Player 2 has less than a full raise on top of the bet.
    let mut bench = Bench::with(&[1_000, 1_000, 150, 1_000], &[], "");
    bench.play(&[(3, "call"), (0, "call"), (1, "call"), (2, "check")]);
    bench.play(&[(1, "bet 100"), (2, "all_in"), (3, "call"), (0, "call")]);
    let view = bench.view();
    assert_eq!(view["bet"], 140);
    // Player 1 has bet: call or fold, no raise.
    assert_eq!(view["to_act"]["player"], 1);
    assert_eq!(view["to_act"]["to_call"], 40);
    assert_eq!(view["to_act"]["min_raise_to"], Value::Null);
    assert_eq!(view["to_act"]["can_all_in"], false);
    for action in [
        json!({ "do": "raise", "to": 300 }),
        json!({ "do": "all_in" }),
    ] {
        assert_eq!(bench.refused(1, action), Refusal::NotAllowed);
    }
    bench.play(&[(1, "call")]);
    assert_eq!(bench.view()["state"], "turn");
}

#[test]
fn those_who_have_not_acted_may_raise_a_short_all_in() {
    let mut bench = Bench::with(&[1_000, 1_000, 150, 1_000], &[], "");
    bench.play(&[(3, "call"), (0, "call"), (1, "call"), (2, "check")]);
    bench.play(&[(1, "bet 100"), (2, "all_in")]);
    // Player 3 has not acted yet; the raise has to add a full bet.
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 240);
    bench.play(&[(3, "raise 240"), (0, "fold")]);
    // That was a full raise: player 1 may raise again.
    assert_eq!(bench.view()["to_act"]["min_raise_to"], 340);
}

#[test]
fn short_all_ins_that_add_up_to_a_full_raise_reopen() {
    let mut bench = Bench::with(&[1_000, 1_000, 150, 210], &[], "");
    bench.play(&[(3, "call"), (0, "call"), (1, "call"), (2, "check")]);
    bench.play(&[(1, "bet 100"), (2, "all_in"), (3, "all_in"), (0, "call")]);
    // 100 to 140 to 200: together a full raise for player 1, who has seen only 100.
    let to_act = bench.view()["to_act"].clone();
    assert_eq!(to_act["player"], 1);
    assert_eq!(to_act["to_call"], 100);
    assert_eq!(to_act["min_raise_to"], 300);
    bench.play(&[(1, "raise 300"), (0, "call")]);
}

#[test]
fn an_all_in_below_the_big_blind() {
    let mut bench = Bench::with(&[1_000, 1_000, 1_000, 14], &[], "");
    bench.play(&[(3, "call"), (0, "call"), (1, "call"), (2, "check")]);
    bench.play(&[(1, "check"), (2, "check"), (3, "all_in")]);
    let to_act = bench.view()["to_act"].clone();
    assert_eq!(to_act["player"], 0);
    assert_eq!(to_act["to_call"], 4);
    assert_eq!(to_act["min_raise_to"], 14);
    bench.play(&[(0, "call")]);
    // Those who checked can only call or fold.
    assert_eq!(bench.view()["to_act"]["min_raise_to"], Value::Null);
    bench.play(&[(1, "call"), (2, "fold")]);
    assert_eq!(bench.view()["state"], "turn");
}

#[test]
fn a_short_big_blind() {
    // The others call the whole big blind.
    let mut bench = Bench::with(&[1_000, 1_000, 3], &[], "");
    assert_eq!(bench.view()["to_act"]["to_call"], 10);
    bench.play(&[(0, "call"), (1, "call")]);
    assert_eq!(bench.view()["state"], "flop");
    assert_eq!(
        bench.view()["pots"],
        json!([{ "amount": 9, "players": [0, 1, 2] }, { "amount": 14, "players": [0, 1] }])
    );

    // Against nobody else only what the blind really put in is owed.
    let mut bench = Bench::with(&[1_000, 1_000, 8], &[], "");
    bench.play(&[(0, "fold")]);
    assert_eq!(bench.view()["to_act"]["to_call"], 3);
    assert_eq!(bench.view()["to_act"]["min_raise_to"], Value::Null);
    bench.play(&[(1, "call")]);
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.view()["result"]["pots"][0]["amount"], 16);

    // Nothing to decide at all: the board comes at once.
    let bench = Bench::with(&[1_000, 3], &["As Ah", "2c 7d"], "Ks Kh 8d 4c 3s");
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.view()["board"].as_array().map(Vec::len), Some(5));
    assert_eq!(bench.stacks(), [1_003, 0]);

    // A small blind that is all-in for less than the big blind has put in.
    let bench = Bench::with(&[3, 1_000], &["As Ah", "2c 7d"], "Ks Kh 8d 4c 3s");
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.stacks(), [6, 997]);
}

#[test]
fn uncalled_chips_go_back() {
    let mut bench = Bench::new(3);
    bench.play(&[(0, "raise 400"), (1, "fold"), (2, "fold")]);
    let view = bench.view();
    assert_eq!(view["result"]["pots"][0]["amount"], 25);
    assert_eq!(view["result"]["shown"], json!([]));
    assert_eq!(bench.stacks(), [1_015, 995, 990]);

    // More than the only caller has.
    let mut bench = Bench::with(&[1_000, 200], &["2c 7d", "As Ah"], "Ks Kh 8d 4c 3s");
    bench.play(&[(0, "all_in"), (1, "call")]);
    assert_eq!(bench.view()["result"]["pots"][0]["amount"], 400);
    assert_eq!(bench.stacks(), [800, 400]);
}

#[test]
fn side_pots_for_every_all_in() {
    // The shorter the stack, the better the hand: each wins one pot.
    let mut bench = Bench::with(
        &[100, 200, 300, 400, 1_000],
        &["As Ah", "Ks Kh", "Qs Qh", "Js Jh", "2c 7d"],
        "3d 4h 8s 9c Td",
    );
    bench.play(&[
        (3, "all_in"),
        (4, "call"),
        (0, "all_in"),
        (1, "all_in"),
        (2, "all_in"),
    ]);
    let view = bench.view();
    assert_eq!(view["state"], "over");
    let pot = |amount: u64, players: &[u64], winner: u64| {
        json!({ "amount": amount, "players": players,
                "winners": [{ "player": winner, "amount": amount }] })
    };
    assert_eq!(
        view["result"]["pots"],
        json!([
            pot(500, &[0, 1, 2, 3, 4], 0),
            pot(400, &[1, 2, 3, 4], 1),
            pot(300, &[2, 3, 4], 2),
            pot(200, &[3, 4], 3),
        ])
    );
    assert_eq!(bench.stacks(), [500, 400, 300, 200, 600]);
    assert_eq!(bench.shown().len(), 5);
}

#[test]
fn folded_chips_stay_and_all_ins_show_every_hand() {
    let mut bench = Bench::with(
        &[1_000, 1_000, 50],
        &["As Ah", "2c 7d", "Ks Kh"],
        "3d 4h 8s 9c Td",
    );
    bench.play(&[(0, "call"), (1, "raise 100"), (2, "all_in"), (0, "call")]);
    assert_eq!(
        bench.view()["pots"],
        json!([{ "amount": 150, "players": [0, 1, 2] }, { "amount": 100, "players": [0, 1] }])
    );
    bench.play(&[(1, "bet 100"), (0, "raise 300"), (1, "fold")]);
    let view = bench.view();
    assert_eq!(view["state"], "over");
    assert_eq!(view["board"].as_array().map(Vec::len), Some(5));
    // 50 each in the main pot, the other two 50 and 100 more in the side pot.
    assert_eq!(bench.stacks(), [1_000 - 200 + 150 + 300, 800, 0]);
    assert_eq!(bench.shown().len(), 2);
}

#[test]
fn split_pots_give_the_odd_chip_left_of_the_button() {
    // The board plays for everybody.
    let board = "As Ks Qs Js Ts";
    let mut bench = Bench::with(&[1_000; 3], &["2c 3c", "4c 5c", "6c 7c"], board);
    bench.play(&[(0, "call"), (1, "fold"), (2, "check")]);
    for _ in 0..3 {
        bench.play(&[(2, "check"), (0, "check")]);
    }
    assert_eq!(
        bench.view()["result"]["pots"][0]["winners"],
        json!([{ "player": 2, "amount": 13 }, { "player": 0, "amount": 12 }])
    );
    // Both tie, so both show.
    assert_eq!(bench.shown().len(), 2);
}

#[test]
fn a_showdown_shows_only_what_it_must() {
    let holes = ["As Ah", "Ks Kh", "Qs Qh", "2c 7d"];
    let board = "3d 4h 8s 9c Td";
    let checked_down = |bench: &mut Bench| {
        bench.play(&[(3, "call"), (0, "call"), (1, "call"), (2, "check")]);
        for _ in 0..2 {
            bench.play(&[(1, "check"), (2, "check"), (3, "check"), (0, "check")]);
        }
    };
    // Checked down: left of the button shows first, worse hands after a better one muck.
    let mut bench = Bench::with(&[1_000; 4], &holes, board);
    checked_down(&mut bench);
    bench.play(&[(1, "check"), (2, "check"), (3, "check"), (0, "check")]);
    assert_eq!(bench.shown(), [(1, "pair".into()), (0, "pair".into())]);
    // The mucked cards are nowhere to be seen.
    let public = bench.view().to_string();
    for card in ["Qs", "Qh", "2c", "7d"] {
        assert!(!public.contains(card), "{card}");
    }
    // Their owner still has them.
    assert_eq!(
        bench.game.private(P[2]).map(|p| p["cards"].clone()),
        Some(json!(["Qs", "Qh"]))
    );

    // Who bet the river shows first.
    let mut bench = Bench::with(&[1_000; 4], &holes, board);
    checked_down(&mut bench);
    bench.play(&[
        (1, "check"),
        (2, "check"),
        (3, "bet 10"),
        (0, "call"),
        (1, "call"),
        (2, "fold"),
    ]);
    assert_eq!(bench.shown(), [(3, "high_card".into()), (0, "pair".into())]);
}

#[test]
fn a_hand_won_by_folds_shows_nothing() {
    let mut bench = Bench::with(&[1_000; 2], &["As Ah", "Ks Kh"], "");
    bench.play(&[(0, "call"), (1, "check"), (1, "bet 10"), (0, "fold")]);
    let view = bench.view();
    assert_eq!(view["result"]["shown"], json!([]));
    assert_eq!(view["board"].as_array().map(Vec::len), Some(3));
    let public = view.to_string();
    for card in ["As", "Ah", "Ks", "Kh"] {
        assert!(!public.contains(card), "{card}");
    }
}

#[test]
fn leaving_folds_at_once() {
    // On their turn.
    let mut bench = Bench::new(3);
    bench.leave(0);
    assert_eq!(bench.to_act(), Some(1));
    assert_eq!(bench.view()["seats"][0]["state"], "left");
    assert_eq!(bench.view()["seats"][0]["has_cards"], false);
    assert_eq!(bench.game.private(P[0]), None);
    assert_eq!(
        bench.refused(0, json!({ "do": "fold" })),
        Refusal::NotSeated
    );
    bench.leave(0);
    bench.play(&[(1, "call"), (2, "check")]);
    bench.fold_round();
    assert_eq!(bench.view()["seats"].as_array().map(Vec::len), Some(2));

    // Out of turn: the turn stays, and so does its clock.
    let mut bench = Bench::new(4);
    let turn = bench.view()["turn"].clone();
    bench.now += 10_000;
    bench.leave(1);
    assert_eq!(bench.to_act(), Some(3));
    assert_eq!(bench.view()["turn"], turn);
    assert_eq!(bench.view()["to_act"]["deadline"], 31_000);
    // Their small blind stays in the pot.
    assert_eq!(bench.view()["pot"], 15);

    // All but one: the hand is over and the chips are the last one's.
    let mut bench = Bench::new(3);
    bench.play(&[(0, "raise 100")]);
    bench.leave(1);
    bench.leave(2);
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.stacks(), [1_015]);
}

#[test]
fn what_a_leaver_bet_stays_in_the_pot() {
    let mut bench = Bench::new(2);
    bench.play(&[(0, "raise 500")]);
    bench.leave(0);
    assert_eq!(bench.stacks(), [1_500]);

    // Beyond what every live player is in for, it goes into the last pot.
    let holes = ["2c 7d", "Ks Kh", "As Ah"];
    let mut bench = Bench::with(&[1_000, 200, 50], &holes, "3d 4h 8s 9c Td");
    bench.play(&[(0, "raise 500"), (1, "all_in")]);
    bench.leave(0);
    bench.play(&[(2, "call")]);
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.stacks(), [600, 150]);

    let mut bench = Bench::with(
        &[1_000, 1_000, 50],
        &["2c 7d", "Ks Kh", "As Ah"],
        "3d 4h 8s 9c Td",
    );
    bench.play(&[(0, "raise 500")]);
    bench.leave(0);
    assert_eq!(bench.to_act(), Some(1));
    bench.play(&[(1, "fold")]);
    // Only the big blind is left.
    assert_eq!(bench.stacks(), [995, 555]);
}

#[test]
fn a_leave_can_end_the_street() {
    let mut bench = Bench::with(&[1_000, 1_000, 30], &[], "");
    bench.play(&[
        (0, "call"),
        (1, "call"),
        (2, "all_in"),
        (0, "call"),
        (1, "call"),
    ]);
    assert_eq!(bench.view()["state"], "flop");
    bench.play(&[(1, "check")]);
    // Player 0 has nobody left to bet against.
    bench.leave(1);
    assert_eq!(bench.view()["state"], "over");
}

#[test]
fn somebody_who_leaves_and_comes_back_in_time_keeps_their_seat() {
    let mut bench = Bench::new(3);
    bench.leave(1);
    assert_eq!(bench.join(1), Ok(()));
    assert_eq!(bench.join(1), Err(Refusal::AlreadySeated));
    assert_eq!(bench.view()["seats"][1]["state"], "folded");
    assert_eq!(bench.view()["seats"][1]["stack"], 995);
    bench.fold_round();
    bench.next_hand(&[], "");
    assert_eq!(bench.view()["seats"][1]["state"], "playing");
}

#[test]
fn coming_back_later_gives_the_old_stack_and_not_a_new_one() {
    let mut bench = Bench::new(3);
    // The small blind goes, and the hand ends without them.
    bench.leave(1);
    bench.fold_round();
    assert_eq!(bench.view()["seats"].as_array().map(Vec::len), Some(2));
    assert_eq!(bench.join(1), Ok(()));
    assert_eq!(bench.view()["seats"][2]["player"], 1);
    assert_eq!(bench.view()["seats"][2]["stack"], 995);
}

#[test]
fn joining() {
    let mut bench = Bench::new(2);
    assert_eq!(bench.join(0), Err(Refusal::AlreadySeated));
    assert_eq!(bench.join(2), Ok(()));
    assert_eq!(bench.view()["seats"][2]["state"], "waiting");
    assert_eq!(bench.view()["seats"][2]["stack"], 1_000);
    assert_eq!(bench.game.private(P[2]), None);
    assert_eq!(
        bench.refused(2, json!({ "do": "fold" })),
        Refusal::NotYourTurn
    );
    // And leaves again before playing.
    bench.leave(2);
    assert_eq!(bench.view()["seats"].as_array().map(Vec::len), Some(2));
    bench.leave(8);
    for player in 2..8 {
        assert_eq!(bench.join(player), Ok(()));
    }
    assert_eq!(bench.join(8), Err(Refusal::TableFull));
    // A seat is free once the hand of the one who left is over.
    bench.leave(1);
    assert_eq!(bench.view()["state"], "over");
    assert_eq!(bench.join(8), Ok(()));
}

/// A small generator, so that a failing seed can be played again.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        // SplitMix64.
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n.max(1) as u64) as usize
    }
}

/// Everything in `value` that reads as a card.
fn cards_in(value: &Value, found: &mut Vec<Card>) {
    match value {
        Value::String(text) => found.extend(text.parse::<Card>()),
        Value::Array(items) => items.iter().for_each(|item| cards_in(item, found)),
        Value::Object(fields) => fields.values().for_each(|field| cards_in(field, found)),
        _ => {}
    }
}

fn all_chips(table: &Table) -> u64 {
    let seats = table.seats.iter();
    let kept: u64 = table.balances.values().map(|chips| chips.0).sum();
    seats.map(|seat| seat.stack.0 + seat.put_in.0).sum::<u64>() + kept
}

/// What always holds, whatever has happened.
fn check_table(table: &Table, view: &Value, at: &str) {
    if table.running() {
        let seat = table.to_act.expect("somebody is to act");
        assert!(table.seats[seat].live(), "{at}: {table:?}");
        assert!(table.seats[seat].stack > Chips::ZERO, "{at}: {table:?}");
        assert!(
            table.seats.iter().filter(|seat| seat.live()).count() >= 2,
            "{at}"
        );
        assert_eq!(view["result"], Value::Null, "{at}");
        // There is always a way on: folding, at the latest when the time is up.
        let mut later = table.clone();
        let mut pick = |n: usize| n - 1;
        let mut ctx = Ctx {
            now: table.deadline,
            pick: &mut pick,
        };
        assert!(later.tick(&mut ctx), "{at}");
        assert!(
            later.turn > table.turn || !later.running(),
            "{at}: {table:?}"
        );
    } else {
        assert_eq!(table.to_act, None, "{at}");
        assert!(
            table
                .seats
                .iter()
                .all(|seat| !seat.left && seat.put_in == Chips::ZERO),
            "{at}"
        );
        assert_eq!(view["next_hand_at"].is_u64(), table.can_deal(), "{at}");
    }
    assert!(table.seats.len() <= 8, "{at}");
    let pot: u64 = table.seats.iter().map(|seat| seat.put_in.0).sum();
    assert_eq!(view["pot"], pot, "{at}");

    // No card shows up that is not on the board or in a hand that was shown.
    let mut allowed = table.board.clone();
    if let Some(outcome) = &table.outcome {
        for shown in &outcome.shown {
            allowed.extend(shown.cards);
            // The hand is the one that was dealt, if they still sit there.
            if let Some(seat) = table.seat_of(shown.player)
                && !table.running()
                && !table.seats[seat].left
                && let Some(hole) = table.seats[seat].hole
            {
                assert_eq!(hole, shown.cards, "{at}");
            }
        }
    }
    let mut public = Vec::new();
    cards_in(view, &mut public);
    for card in public {
        assert!(allowed.contains(&card), "{at}: {card} in {view}");
    }
}

/// A move the public view offers, or something close to it.
fn some_move(view: &Value, random: &mut Random) -> Value {
    let turn = view["turn"].as_u64().unwrap_or_default();
    let to_act = &view["to_act"];
    let least = to_act["min_raise_to"].as_u64().unwrap_or_default();
    let most = to_act["max_raise_to"].as_u64().unwrap_or(least);
    let to = match random.below(4) {
        0 => least,
        1 => most,
        _ => least + random.below((most - least) as usize + 1) as u64,
    };
    let kind = if view["bet"] == 0 { "bet" } else { "raise" };
    match random.below(8) {
        0 => json!({ "do": "fold", "turn": turn }),
        1 | 2 if to_act["to_call"] == 0 => json!({ "do": "check", "turn": turn }),
        1..=4 => json!({ "do": "call", "turn": turn }),
        5 | 6 => json!({ "do": kind, "turn": turn, "to": to }),
        _ => json!({ "do": "all_in", "turn": turn }),
    }
}

fn junk(view: &Value, random: &mut Random) -> Value {
    let turn = view["turn"].as_u64().unwrap_or_default();
    let numbers = [0, 1, 9, 10, 1_000_000, u64::MAX];
    let number = numbers[random.below(numbers.len())];
    let turns = [turn, turn.wrapping_sub(1), turn + 1, number];
    let turn = turns[random.below(turns.len())];
    let words = [
        "fold", "check", "call", "bet", "raise", "all_in", "rebuy", "deal", "",
    ];
    match random.below(6) {
        0 => json!(null),
        1 => json!([number, "fold"]),
        2 => json!({ "do": number }),
        3 => json!({ "do": words[random.below(words.len())] }),
        _ => json!({ "do": words[random.below(words.len())], "turn": turn, "to": number }),
    }
}

#[test]
fn random_play() {
    let (mut hands, mut side_pots, mut showdowns, mut rebuys, mut leaves) = (0, 0, 0, 0, 0);
    for seed in 0..16 {
        let mut random = Random(seed);
        let big_blind = 2 + random.below(19) as u64;
        let stack = 10.max(2 * big_blind) + random.below(300) as u64;
        let options = json!({ "stack": stack, "big_blind": big_blind,
                              "small_blind": 1 + random.below(big_blind as usize) });
        let options = Options::read(&options).expect("sane");
        let count = 2 + random.below(7);
        let mut dealer = Random(seed ^ 0xdead_beef);
        let mut pick = |n: usize| dealer.below(n);
        let mut now = 1_000_u64;
        let players: Vec<PlayerId> = (0..count as u32).map(PlayerId).collect();
        let mut game = Poker(Table::new(
            options,
            &players,
            &mut Ctx {
                now,
                pick: &mut pick,
            },
        ));
        // Every chip that was brought to the table and not taken away again.
        let mut chips = stack * count as u64;
        let mut hand = 0;

        let mut view = game.public();
        check_table(&game.0, &view, "new table");
        for step in 0..500 {
            let at = format!("seed {seed}, step {step}");
            let before = format!("{:?}", game.0);
            let table_before = game.0.clone();
            let somebody = PlayerId(random.below(12) as u32);
            let mut ctx = Ctx {
                now,
                pick: &mut pick,
            };
            let mut refused = false;
            let mut idle = false;
            match random.below(100) {
                0..=54 => {
                    if let Some(player) = view["to_act"]["player"].as_u64() {
                        let action = some_move(&view, &mut random);
                        let result = game.act(PlayerId(player as u32), &action, &mut ctx);
                        refused = result.is_err();
                    }
                }
                55..=69 => {
                    let action = junk(&view, &mut random);
                    refused = game.act(somebody, &action, &mut ctx).is_err();
                    if !refused && action["do"] == "rebuy" {
                        chips += stack;
                    }
                }
                70..=74 => {
                    let result = game.act(somebody, &json!({ "do": "rebuy" }), &mut ctx);
                    refused = result.is_err();
                    if result.is_ok() {
                        chips += stack;
                        rebuys += 1;
                    }
                }
                75..=78 => {
                    let new = game.0.seat_of(somebody).is_none()
                        && !game.0.balances.contains_key(&somebody);
                    match game.join(somebody, &mut ctx) {
                        Ok(()) if new => chips += stack,
                        Ok(()) => {}
                        Err(_) => refused = true,
                    }
                }
                79..=81 => {
                    game.leave(somebody, &mut ctx);
                    leaves += 1;
                }
                _ => {
                    now += [0, 1_000, 7_000, 30_000, 100_000][random.below(5)];
                    ctx.now = now;
                    let changed = game.tick(&mut ctx);
                    assert_eq!(changed, format!("{:?}", game.0) != before, "{at}");
                    idle = !changed;
                }
            }
            if refused {
                assert_eq!(format!("{:?}", game.0), before, "{at}");
                assert_eq!(game.public(), view, "{at}");
                let was = Poker(table_before);
                for p in (0..12).map(PlayerId) {
                    assert_eq!(game.private(p), was.private(p), "{at}");
                }
            }
            assert_eq!(all_chips(&game.0), chips, "{at}: {before}\n{:?}", game.0);
            // A table that did not change has been checked already.
            let after = if refused || idle {
                view.clone()
            } else {
                let after = game.public();
                check_table(&game.0, &after, &at);
                after
            };
            if game.0.hand != hand {
                hand = game.0.hand;
                hands += 1;
            }
            if let Some(outcome) = game.0.outcome.as_ref().filter(|_| view["result"].is_null()) {
                side_pots += usize::from(outcome.pots.len() > 1);
                showdowns += usize::from(!outcome.shown.is_empty());
                for pot in &outcome.pots {
                    let paid: u64 = pot.winners.iter().map(|share| share.amount.0).sum();
                    assert_eq!(paid, pot.amount.0, "{at}");
                }
            }
            view = after;
        }

        // Left alone, the table plays its hand to the end.
        for _ in 0..200 {
            if !game.0.running() {
                break;
            }
            now += 30_000;
            assert!(
                game.tick(&mut Ctx {
                    now,
                    pick: &mut pick
                }),
                "seed {seed}"
            );
        }
        assert!(!game.0.running(), "seed {seed}: {:?}", game.0);
        assert_eq!(all_chips(&game.0), chips, "seed {seed}");
    }
    // The test is worth nothing if it does not get there.
    assert!(
        hands > 200 && side_pots > 40 && showdowns > 120 && rebuys > 50 && leaves > 100,
        "{hands} hands, {side_pots} side pots, {showdowns} showdowns, {rebuys} rebuys, \
         {leaves} leaves"
    );
}
