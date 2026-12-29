//! Each rule by itself at a table with known hands, and long games of random moves.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;

const LIMIT: u64 = 30_000;

const A: PlayerId = PlayerId(1);
const B: PlayerId = PlayerId(2);
const C: PlayerId = PlayerId(3);

fn cards(text: &str) -> Vec<Card> {
    text.split_whitespace()
        .map(|card| card.parse().unwrap())
        .collect()
}

fn players(count: u32) -> Vec<PlayerId> {
    (1..=count).map(PlayerId).collect()
}

pub(super) fn with_ctx<T>(now: u64, run: impl FnOnce(&mut Ctx<'_>) -> T) -> T {
    let mut pick = |_| 0;
    run(&mut Ctx {
        now,
        pick: &mut pick,
    })
}

/// A table in the middle of its first round, player 1 to move: everybody holds `hands`, `top`
/// is face up and the draw pile is the rest of the deck in the order of [`deck`].
fn table_with(options: &Value, hands: &[&str], top: &str) -> LastCard {
    let seats = players(hands.len() as u32);
    let mut table = with_ctx(0, |ctx| LastCard::new(options, &seats, ctx)).unwrap();
    let mut rest = deck();
    let mut take = |card: Card| {
        let at = rest.iter().position(|&other| other == card).unwrap();
        rest.remove(at)
    };
    for (seat, hand) in table.seats.iter_mut().zip(hands) {
        seat.hand = cards(hand).into_iter().map(&mut take).collect();
    }
    table.top = take(cards(top)[0]);
    table.colour = table.top.colour().unwrap_or(Colour::Coral);
    table.discard.clear();
    table.draw = rest.into();
    table
}

fn table(hands: &[&str], top: &str) -> LastCard {
    table_with(&json!({}), hands, top)
}

fn hand(table: &LastCard, player: PlayerId) -> Vec<Card> {
    table.seat(player).unwrap().hand.clone()
}

fn count(table: &LastCard, player: PlayerId) -> usize {
    hand(table, player).len()
}

pub(super) fn current(table: &LastCard) -> Option<PlayerId> {
    match table.phase {
        Phase::Turn { player, .. } => Some(player),
        Phase::Over { .. } => None,
    }
}

/// Puts `next` on top of the draw pile.
fn stack(table: &mut LastCard, next: &str) {
    for card in cards(next).into_iter().rev() {
        let at = table.draw.iter().position(|&other| other == card).unwrap();
        table.draw.remove(at);
        table.draw.push_front(card);
    }
}

fn act(table: &mut LastCard, player: PlayerId, action: Value) -> Result<(), Refusal> {
    let before = table.clone();
    let result = with_ctx(1_000, |ctx| table.act(player, &action, ctx));
    if result.is_err() {
        assert_eq!(*table, before, "a refused action changes nothing");
    }
    result
}

fn play(table: &mut LastCard, player: PlayerId, card: &str) -> Result<(), Refusal> {
    let action = json!({ "do": "play", "turn": table.turn, "card": card });
    act(table, player, action)
}

fn play_as(
    table: &mut LastCard,
    player: PlayerId,
    card: &str,
    colour: &str,
) -> Result<(), Refusal> {
    let action = json!({ "do": "play", "turn": table.turn, "card": card, "colour": colour });
    act(table, player, action)
}

fn draw(table: &mut LastCard, player: PlayerId) -> Result<(), Refusal> {
    let action = json!({ "do": "draw", "turn": table.turn });
    act(table, player, action)
}

fn pass(table: &mut LastCard, player: PlayerId) -> Result<(), Refusal> {
    let action = json!({ "do": "pass", "turn": table.turn });
    act(table, player, action)
}

fn call(table: &mut LastCard, player: PlayerId) -> Result<(), Refusal> {
    act(table, player, json!({ "do": "call" }))
}

fn catch(table: &mut LastCard, by: PlayerId, player: PlayerId) -> Result<(), Refusal> {
    act(table, by, json!({ "do": "catch", "player": player }))
}

fn tick_at(table: &mut LastCard, now: u64) -> bool {
    with_ctx(now, |ctx| table.tick(ctx))
}

fn time_up(table: &mut LastCard) -> bool {
    let deadline = table.deadline;
    tick_at(table, deadline)
}

fn join(table: &mut LastCard, player: PlayerId) -> Result<(), Refusal> {
    with_ctx(1_000, |ctx| table.join(player, ctx))
}

fn leave(table: &mut LastCard, player: PlayerId) {
    with_ctx(1_000, |ctx| table.leave(player, ctx));
}

fn private(table: &LastCard, player: PlayerId) -> Value {
    table.private(player).unwrap_or_default()
}

/// Every card of the table, wherever it is.
pub(super) fn all_cards(table: &LastCard) -> Vec<Card> {
    let mut all: Vec<_> = table
        .seats
        .iter()
        .flat_map(|seat| &seat.hand)
        .chain(&table.draw)
        .chain(&table.discard)
        .copied()
        .chain([table.top])
        .collect();
    all.sort_unstable();
    all
}

fn whole_deck() -> Vec<Card> {
    let mut all = deck();
    all.sort_unstable();
    all
}

/// A small generator for the tests (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((x ^ (x >> 31)) % n as u64) as usize
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn of<T: Clone>(&mut self, items: &[T]) -> Option<T> {
        (!items.is_empty()).then(|| items[self.below(items.len())].clone())
    }
}

#[test]
fn dealing() {
    for seed in 0..300 {
        let mut random = Random(seed);
        let number = 2 + random.below(7);
        let mut pick = |n| random.below(n);
        let mut ctx = Ctx {
            now: 500,
            pick: &mut pick,
        };
        let table = LastCard::new(&json!({}), &players(number as u32), &mut ctx).unwrap();
        for seat in &table.seats {
            assert_eq!(seat.hand.len(), 7);
        }
        assert!(table.top.is_number());
        assert_eq!(table.colour, table.top.colour().unwrap());
        assert_eq!(table.draw.len(), 108 - 7 * number - 1);
        assert_eq!(all_cards(&table), whole_deck());
        assert_eq!(current(&table), Some(A));
        assert_eq!(table.deadline, 500 + LIMIT);
    }
}

#[test]
fn the_table_is_made_by_the_common_door() {
    let make = |options| {
        with_ctx(0, |ctx| {
            crate::game::create(GameKind::LastCard, &options, &players(2), ctx).map(|g| g.public())
        })
    };
    let public = make(json!({ "seconds": 10, "target": 200 })).unwrap();
    assert_eq!(public["deadline"], 10_000);
    assert_eq!(public["target"], 200);
    assert_eq!(public["seconds"], 10);
    assert_eq!(make(json!({ "seconds": 0 })), Err(Refusal::BadOptions));
}

#[test]
fn the_views() {
    let mut table = table(&["w4 c2 t9 c2", "a1 a2"], "c7");
    let public = table.public();
    assert_eq!(
        public,
        json!({
            "phase": "playing",
            "turn": 1,
            "seats": [
                { "player": 1, "cards": 4, "points": 0, "called": false, "playing": true },
                { "player": 2, "cards": 2, "points": 0, "called": false, "playing": true },
            ],
            "direction": 1,
            "current": 1,
            "drawn": false,
            "deadline": LIMIT,
            "top": "c7",
            "colour": "coral",
            "draw_pile": 101,
            "catch": null,
            "last": { "seq": 1, "event": "dealt", "player": 1 },
            "result": null,
            "target": 0,
            "seconds": 30,
        })
    );
    assert_eq!(
        private(&table, A),
        json!({ "hand": ["c2", "c2", "t9", "w4"], "playable": ["c2"], "drawn": null })
    );
    assert_eq!(
        private(&table, B),
        json!({ "hand": ["a1", "a2"], "playable": [], "drawn": null })
    );
    assert_eq!(table.private(C), None);

    play(&mut table, A, "c2").unwrap();
    assert_eq!(
        table.public()["last"],
        json!({
            "seq": 2, "event": "played", "player": 1, "card": "c2", "colour": "coral",
            "hit": null, "drew": 0,
        })
    );
}

#[test]
fn colour_number_or_symbol_must_match() {
    let start = table(&["c1 a7 t2 ts", "a1 a2"], "c7");
    for card in ["c1", "a7"] {
        let mut table = start.clone();
        assert_eq!(play(&mut table, A, card), Ok(()));
        assert_eq!(table.top.to_string(), card);
        assert_eq!(current(&table), Some(B));
        assert_eq!(table.turn, 2);
        assert_eq!(count(&table, A), 3);
    }
    let mut table = start;
    for card in ["t2", "ts", "c2", "w"] {
        assert_eq!(
            play(&mut table, A, card),
            Err(Refusal::NotAllowed),
            "{card}"
        );
    }
}

#[test]
fn a_wild_card_names_the_colour() {
    let mut table = table(&["w c1 c2", "c3 t1 a1"], "c7");
    assert_eq!(play(&mut table, A, "w"), Err(Refusal::BadAction));
    assert_eq!(
        play_as(&mut table, A, "c1", "teal"),
        Err(Refusal::BadAction)
    );
    assert_eq!(play_as(&mut table, A, "w", "red"), Err(Refusal::BadAction));
    assert_eq!(play_as(&mut table, A, "w", "teal"), Ok(()));
    assert_eq!(table.public()["top"], "w");
    assert_eq!(table.public()["colour"], "teal");
    assert_eq!(private(&table, B)["playable"], json!(["t1"]));
    assert_eq!(play(&mut table, B, "c3"), Err(Refusal::NotAllowed));
    assert_eq!(play(&mut table, B, "t1"), Ok(()));
}

#[test]
fn wild_draw_four_only_without_the_colour() {
    let start = table(&["w4 c1 t2", "a1 a2", "a3 a4"], "c7");
    let mut table_1 = start.clone();
    assert_eq!(
        play_as(&mut table_1, A, "w4", "teal"),
        Err(Refusal::NotAllowed)
    );

    let mut table = table(&["w4 a7 w", "a1 a2", "a3 a4"], "c7");
    assert_eq!(play_as(&mut table, A, "w4", "violet"), Ok(()));
    assert_eq!(count(&table, B), 6);
    assert_eq!(current(&table), Some(C));
    assert_eq!(table.colour, Colour::Violet);
    assert_eq!(table.public()["last"]["hit"], 2);
    assert_eq!(table.public()["last"]["drew"], 4);
}

#[test]
fn skip_and_draw_two_miss_the_next_turn() {
    let hands = ["cs cd c1", "a1 as ad", "a3 a4"];
    let mut table_1 = table(&hands, "c7");
    play(&mut table_1, A, "cs").unwrap();
    assert_eq!(current(&table_1), Some(C));
    assert_eq!(count(&table_1, B), 3);
    assert_eq!(table_1.public()["last"]["hit"], 2);

    let mut table = table(&hands, "c7");
    play(&mut table, A, "cd").unwrap();
    assert_eq!(current(&table), Some(C));
    // Drawn at once: there is no stacking.
    assert_eq!(count(&table, B), 5);
    assert_eq!(play(&mut table, B, "ad"), Err(Refusal::NotYourTurn));
}

#[test]
fn reverse_turns_the_order_round() {
    let mut three = table(&["cr c1 c2", "c3 c4", "c5 cr c6"], "c7");
    play(&mut three, A, "cr").unwrap();
    assert_eq!(current(&three), Some(C));
    assert_eq!(three.public()["direction"], -1);
    play(&mut three, C, "c5").unwrap();
    assert_eq!(current(&three), Some(B));
    play(&mut three, B, "c3").unwrap();
    assert_eq!(current(&three), Some(A));

    // With two players it is a skip.
    let mut two = table(&["cr c1 c2", "c3 c4"], "c7");
    play(&mut two, A, "cr").unwrap();
    assert_eq!(current(&two), Some(A));
    assert_eq!(two.turn, 2);
    assert_eq!(two.public()["direction"], 1);
}

#[test]
fn late_messages_do_not_act() {
    let mut table = table(&["cr c1 c2", "c3 c4"], "c7");
    let old = table.turn;
    play(&mut table, A, "cr").unwrap();
    // It is their turn again, but another one.
    for late in [
        json!({ "do": "play", "turn": old, "card": "c1" }),
        json!({ "do": "draw", "turn": old }),
        json!({ "do": "pass", "turn": old }),
        json!({ "do": "draw", "turn": old + 2 }),
    ] {
        assert_eq!(act(&mut table, A, late), Err(Refusal::NotYourTurn));
    }
}

#[test]
fn drawing() {
    let start = table(&["c1 c2", "a1 a2"], "c7");

    // What goes may be played or passed, and nothing else.
    let mut goes = start.clone();
    stack(&mut goes, "c4");
    assert_eq!(pass(&mut goes, A), Err(Refusal::NotAllowed));
    assert_eq!(draw(&mut goes, A), Ok(()));
    assert_eq!(current(&goes), Some(A));
    assert_eq!(goes.turn, 1);
    assert_eq!(goes.public()["drawn"], true);
    assert_eq!(goes.public()["last"]["event"], "drew");
    assert_eq!(
        private(&goes, A),
        json!({ "hand": ["c1", "c2", "c4"], "playable": ["c4"], "drawn": "c4" })
    );
    assert_eq!(draw(&mut goes, A), Err(Refusal::NotAllowed));
    assert_eq!(play(&mut goes, A, "c1"), Err(Refusal::NotAllowed));
    let mut passed = goes.clone();
    assert_eq!(play(&mut goes, A, "c4"), Ok(()));
    assert_eq!(pass(&mut passed, A), Ok(()));
    assert_eq!(current(&passed), Some(B));
    assert_eq!(count(&passed, A), 3);

    // What does not go ends the turn.
    let mut stays = start;
    stack(&mut stays, "t4");
    assert_eq!(draw(&mut stays, A), Ok(()));
    assert_eq!(current(&stays), Some(B));
    assert_eq!(count(&stays, A), 3);
    assert_eq!(
        stays.public()["last"],
        json!({ "seq": 2, "event": "passed", "player": 1, "drew": 1, "timeout": false })
    );
}

#[test]
fn the_draw_pile_is_made_again() {
    let mut table = table(&["c1 c2", "a1 a2"], "c7");
    table.discard = table.draw.drain(..).collect();
    let under = table.discard.len();
    draw(&mut table, A).unwrap();
    assert_eq!(count(&table, A), 3);
    assert_eq!(table.top.to_string(), "c7");
    assert!(table.discard.is_empty());
    assert_eq!(table.draw.len(), under - 1);
    assert_eq!(all_cards(&table), whole_deck());
}

#[test]
fn with_nothing_to_draw_the_player_passes() {
    let mut table = table(&["c1 c2", "a1 a2"], "c7");
    let rest: Vec<_> = table.draw.drain(..).collect();
    table.seats[1].hand.extend(rest);
    draw(&mut table, A).unwrap();
    assert_eq!(current(&table), Some(B));
    assert_eq!(count(&table, A), 2);
    assert_eq!(table.public()["last"]["drew"], 0);
    assert_eq!(all_cards(&table), whole_deck());
}

#[test]
fn last_card_called_with_the_play() {
    let mut table = table(&["c1 c2", "c3 c4 c5"], "c7");
    let action = json!({ "do": "play", "turn": 1, "card": "c1", "call": true });
    act(&mut table, A, action).unwrap();
    assert_eq!(table.public()["seats"][0]["called"], true);
    assert_eq!(table.public()["catch"], Value::Null);
    assert_eq!(catch(&mut table, B, A), Err(Refusal::NotAllowed));
    assert_eq!(call(&mut table, A), Err(Refusal::NotAllowed));

    // A call that leaves more than one card counts for nothing.
    let action = json!({ "do": "play", "turn": 2, "card": "c3", "call": true });
    act(&mut table, B, action).unwrap();
    assert_eq!(table.public()["seats"][1]["called"], false);
}

#[test]
fn last_card_called_right_after() {
    let mut table = table(&["c1 c2", "c3 c4 c5"], "c7");
    play(&mut table, A, "c1").unwrap();
    assert_eq!(table.public()["catch"], 1);
    assert_eq!(call(&mut table, B), Err(Refusal::NotAllowed));
    assert_eq!(call(&mut table, A), Ok(()));
    assert_eq!(table.public()["seats"][0]["called"], true);
    assert_eq!(table.public()["last"]["event"], "called");
    assert_eq!(catch(&mut table, B, A), Err(Refusal::NotAllowed));
}

#[test]
fn who_forgot_can_be_caught() {
    let mut table = table(&["c1 c2", "c3 c4 c5", "a1 a2"], "c7");
    play(&mut table, A, "c1").unwrap();
    assert_eq!(catch(&mut table, A, A), Err(Refusal::NotAllowed));
    assert_eq!(catch(&mut table, C, B), Err(Refusal::NotAllowed));
    join(&mut table, PlayerId(9)).unwrap();
    assert_eq!(
        catch(&mut table, PlayerId(9), A),
        Err(Refusal::NotAllowed),
        "waits for the next round"
    );
    assert_eq!(catch(&mut table, C, A), Ok(()), "not only the next player");
    assert_eq!(count(&table, A), 3);
    assert_eq!(
        table.public()["last"],
        json!({ "seq": 3, "event": "caught", "player": 1, "by": 3, "drew": 2 })
    );
    assert_eq!(catch(&mut table, B, A), Err(Refusal::NotAllowed));
    assert_eq!(current(&table), Some(B), "catching takes no turn");
}

#[test]
fn the_next_move_ends_the_chance_to_catch() {
    let mut start = table(&["c1 c2", "c3 c4 c5", "a1 a2"], "c7");
    play(&mut start, A, "c1").unwrap();
    let moves: [fn(&mut LastCard); 3] = [
        |table| play(table, B, "c3").unwrap(),
        |table| draw(table, B).unwrap(),
        |table| assert!(time_up(table)),
    ];
    for next in moves {
        let mut table = start.clone();
        // A refused move is none.
        assert_eq!(play(&mut table, B, "a1"), Err(Refusal::NotAllowed));
        assert_eq!(table.public()["catch"], 1);
        next(&mut table);
        assert_eq!(table.public()["catch"], Value::Null);
        assert_eq!(catch(&mut table, C, A), Err(Refusal::NotAllowed));
        assert_eq!(call(&mut table, A), Err(Refusal::NotAllowed));
    }
}

#[test]
fn more_cards_take_the_call_back() {
    let mut table = table(&["c1 c2", "cd c4 c5"], "c7");
    let action = json!({ "do": "play", "turn": 1, "card": "c1", "call": true });
    act(&mut table, A, action).unwrap();
    play(&mut table, B, "cd").unwrap();
    assert_eq!(count(&table, A), 3);
    assert_eq!(table.public()["seats"][0]["called"], false);
}

#[test]
fn the_winner_gets_what_the_others_hold() {
    let mut table = table(&["c1", "a9 ts w", "a0 ad w4 t5"], "c7");
    play(&mut table, A, "c1").unwrap();
    assert_eq!(current(&table), None);
    assert_eq!(table.public()["phase"], "over");
    assert_eq!(
        table.public()["result"],
        json!({ "winner": 1, "points": 9 + 20 + 50 + 20 + 50 + 5, "match": false })
    );
    assert_eq!(table.public()["seats"][0]["points"], 154);
    assert_eq!(private(&table, B)["playable"], json!([]));
    assert_eq!(draw(&mut table, B), Err(Refusal::NotYourTurn));
    assert_eq!(catch(&mut table, B, A), Err(Refusal::NotAllowed));
}

#[test]
fn a_last_draw_card_still_counts() {
    let mut table = table(&["cd", "a1 a2"], "c7");
    stack(&mut table, "w w4");
    play(&mut table, A, "cd").unwrap();
    assert_eq!(count(&table, B), 4);
    assert_eq!(table.public()["result"]["points"], 1 + 2 + 50 + 50);
}

#[test]
fn the_match_ends_at_the_target() {
    for (target, won) in [(0, false), (100, true), (101, false)] {
        let mut table = table_with(&json!({ "target": target }), &["c1", "w w"], "c7");
        play(&mut table, A, "c1").unwrap();
        assert_eq!(table.public()["result"]["match"], won, "{target}");
        assert_eq!(table.public()["seats"][0]["points"], 100);
        assert!(time_up(&mut table));
        let kept = if won { 0 } else { 100 };
        assert_eq!(table.public()["seats"][0]["points"], kept, "{target}");
    }
}

#[test]
fn the_next_round() {
    let mut table = table(&["c1", "a1 a2", "a3"], "c7");
    play(&mut table, A, "c1").unwrap();
    let over = table.deadline;
    assert_eq!(over, 1_000 + RESULT_MS);
    join(&mut table, PlayerId(4)).unwrap();
    assert!(!tick_at(&mut table, over - 1));
    assert!(tick_at(&mut table, over));
    assert_eq!(current(&table), Some(B), "the start moves on");
    assert_eq!(table.turn, 2);
    assert!(table.seats.iter().all(|s| s.playing && s.hand.len() == 7));
    assert_eq!(table.seats.len(), 4);
    assert_eq!(table.public()["result"], Value::Null);
    assert_eq!(all_cards(&table), whole_deck());
}

#[test]
fn the_start_goes_round() {
    let mut table = table(&["c1", "a1", "a2"], "c7");
    let mut starters = vec![A];
    for _ in 0..4 {
        with_ctx(0, |ctx| table.finish(None, ctx));
        assert!(time_up(&mut table));
        starters.push(current(&table).unwrap());
    }
    assert_eq!(starters, [A, B, C, A, B]);

    // The starter leaves: the one after them is next.
    with_ctx(0, |ctx| table.finish(None, ctx));
    leave(&mut table, B);
    assert!(time_up(&mut table));
    assert_eq!(current(&table), Some(C));
}

#[test]
fn joining() {
    let mut table = table(&["c1 c2", "a1 a2"], "c7");
    assert_eq!(join(&mut table, A), Err(Refusal::AlreadySeated));
    for new in 3..=8 {
        assert_eq!(join(&mut table, PlayerId(new)), Ok(()));
    }
    assert_eq!(join(&mut table, PlayerId(9)), Err(Refusal::TableFull));
    assert_eq!(join(&mut table, C), Err(Refusal::AlreadySeated));
    assert_eq!(table.private(C), None);
    assert_eq!(table.public()["seats"][2]["playing"], false);
    assert_eq!(table.public()["seats"][2]["cards"], 0);
    assert_eq!(draw(&mut table, C), Err(Refusal::NotYourTurn));
    assert_eq!(draw(&mut table, PlayerId(9)), Err(Refusal::NotSeated));
    // The turn goes past those who wait.
    play(&mut table, A, "c1").unwrap();
    assert_eq!(current(&table), Some(B));
    play(&mut table, B, "a1").unwrap();
}

#[test]
fn leaving() {
    let start = table(&["c1 c2", "a1 a2", "a3 a4"], "c7");

    // Out of turn: the turn stays.
    let mut table_1 = start.clone();
    let under = hand(&table_1, B);
    leave(&mut table_1, B);
    assert_eq!(current(&table_1), Some(A));
    assert_eq!(table_1.turn, 1);
    assert!(table_1.draw.iter().rev().take(2).rev().eq(&under));
    assert_eq!(all_cards(&table_1), whole_deck());
    assert_eq!(table_1.public()["last"]["event"], "left");

    // In turn: the next one is up.
    let mut table = start;
    leave(&mut table, A);
    assert_eq!(current(&table), Some(B));
    assert_eq!(table.turn, 2);
    leave(&mut table, A);
    assert_eq!(table.turn, 2);

    // One left: the round ends.
    leave(&mut table, B);
    assert_eq!(
        table.public()["result"],
        json!({ "winner": null, "points": 0, "match": false })
    );
    assert_eq!(table.public()["deadline"], Value::Null);
    assert_eq!(all_cards(&table), whole_deck());
    assert!(!tick_at(&mut table, u64::MAX), "too few to deal");
    join(&mut table, A).unwrap();
    assert!(table.public()["deadline"].is_u64());
    assert!(time_up(&mut table));
    assert_eq!(current(&table), Some(A));

    leave(&mut table, A);
    leave(&mut table, C);
    assert_eq!(table.public()["seats"], json!([]));
    assert!(!tick_at(&mut table, u64::MAX));
}

#[test]
fn leaving_takes_the_chance_to_catch() {
    let mut table = table(&["c1 c2", "c3 c4 c5", "a1 a2"], "c7");
    play(&mut table, A, "c1").unwrap();
    leave(&mut table, A);
    assert_eq!(table.public()["catch"], Value::Null);
    assert_eq!(catch(&mut table, C, A), Err(Refusal::NotAllowed));
}

#[test]
fn time_runs_out() {
    let mut start = table(&["c1 c2", "a1 a2"], "c7");
    stack(&mut start, "c4");
    assert!(!tick_at(&mut start, LIMIT - 1));

    let mut table_1 = start.clone();
    assert!(tick_at(&mut table_1, LIMIT));
    assert_eq!(count(&table_1, A), 3, "draws one, plays nothing");
    assert_eq!(current(&table_1), Some(B));
    assert_eq!(table_1.deadline, 2 * LIMIT);
    assert_eq!(
        table_1.public()["last"],
        json!({ "seq": 2, "event": "passed", "player": 1, "drew": 1, "timeout": true })
    );

    let mut table = start;
    draw(&mut table, A).unwrap();
    assert!(tick_at(&mut table, LIMIT));
    assert_eq!(count(&table, A), 3, "has drawn already");
    assert_eq!(current(&table), Some(B));
}

#[test]
fn junk_is_refused() {
    let mut table = table(&["c1 c2", "a1 a2"], "c7");
    for junk in [
        json!(null),
        json!(7),
        json!("draw"),
        json!([]),
        json!({}),
        json!({ "do": 1 }),
        json!({ "do": "cheat" }),
        json!({ "do": "draw" }),
        json!({ "do": "draw", "turn": "1" }),
        json!({ "do": "draw", "turn": -1 }),
        json!({ "do": "play", "turn": 1 }),
        json!({ "do": "play", "turn": 1, "card": "zz" }),
        json!({ "do": "play", "turn": 1, "card": "c1", "call": "yes" }),
        json!({ "do": "catch" }),
        json!({ "do": "catch", "player": "2" }),
    ] {
        assert_eq!(
            act(&mut table, A, junk.clone()),
            Err(Refusal::BadAction),
            "{junk}"
        );
    }
}

/// The public view must not depend on which hidden card is where.
fn assert_nothing_hidden_shows(table: &LastCard, random: &mut Random) {
    let mut hidden: Vec<Card> = table
        .seats
        .iter()
        .flat_map(|seat| &seat.hand)
        .chain(&table.draw)
        .chain(&table.discard)
        .copied()
        .collect();
    shuffle(&mut hidden, &mut |n| random.below(n));
    let mut other = table.clone();
    let mut hidden = hidden.into_iter();
    for card in other
        .seats
        .iter_mut()
        .flat_map(|seat| &mut seat.hand)
        .chain(&mut other.draw)
        .chain(&mut other.discard)
    {
        *card = hidden.next().unwrap();
    }
    assert_eq!(table.public(), other.public());
}

fn assert_sound(table: &LastCard) {
    assert_eq!(all_cards(table), whole_deck());
    assert!(table.seats.len() <= 8);
    let mut seen: Vec<_> = table.seats.iter().map(|seat| seat.player).collect();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen.len(), table.seats.len());
    for seat in &table.seats {
        assert!(!seat.called || seat.hand.len() == 1);
    }
    if let Some(forgot) = table.forgot {
        let seat = table.seat(forgot).unwrap();
        assert!(seat.playing && !seat.called && seat.hand.len() == 1);
    }
    if let Some(colour) = table.top.colour() {
        assert_eq!(table.colour, colour);
    }
    if let Some(player) = current(table) {
        assert!(table.seat(player).unwrap().playing);
        assert!(table.playing().count() >= 2);
        assert!(table.playing().all(|seat| !seat.hand.is_empty()));
    }
}

/// Left alone, the game moves on by itself as long as there are two to play.
fn assert_moves_on(table: &LastCard) {
    let mut probe = table.clone();
    let can = current(table).is_some() || table.seats.len() >= 2;
    assert_eq!(time_up(&mut probe), can);
    assert_eq!(probe.turn > table.turn, can);
}

/// What a player who knows the game would do now.
fn sensible(table: &LastCard, random: &mut Random) -> Option<(PlayerId, Value)> {
    let player = current(table)?;
    let view = private(table, player);
    let turn = table.turn;
    let playable = view["playable"].as_array().cloned().unwrap_or_default();
    let action = match random.of(&playable).filter(|_| random.chance(90)) {
        Some(card) => {
            let mut action = json!({ "do": "play", "turn": turn, "card": card });
            if card == "w" || card == "w4" {
                action["colour"] = json!(random.of(&Colour::ALL));
            }
            if random.chance(50) {
                action["call"] = json!(true);
            }
            action
        }
        None if view["drawn"].is_null() => json!({ "do": "draw", "turn": turn }),
        None => json!({ "do": "pass", "turn": turn }),
    };
    Some((player, action))
}

/// Anything at all, mostly almost right.
fn nonsense(table: &LastCard, random: &mut Random) -> Value {
    let turn = table.turn + random.below(3) as u64 - 1;
    let card = random.of(&deck()).unwrap();
    let colour = random.of(&Colour::ALL);
    let player = random.below(12);
    random
        .of(&[
            json!({ "do": "play", "turn": turn, "card": card }),
            json!({ "do": "play", "turn": turn, "card": card, "colour": colour, "call": true }),
            json!({ "do": "draw", "turn": turn }),
            json!({ "do": "pass", "turn": turn }),
            json!({ "do": "call" }),
            json!({ "do": "catch", "player": player }),
            json!({ "do": "catch", "player": table.forgot }),
            json!({ "do": "deal" }),
            json!({ "turn": turn }),
            json!(null),
        ])
        .unwrap()
}

#[test]
fn long_games_of_random_moves() {
    let mut happened = BTreeMap::<&str, u32>::new();
    for seed in 0..24 {
        let mut random = Random(seed);
        let mut shuffles = Random(seed ^ 0xDEA1);
        let mut pick = move |n| shuffles.below(n);
        let mut now = 0;
        let target = [0, 100, 300][random.below(3)];
        let options = json!({ "target": target });
        let seats = players(2 + random.below(7) as u32);
        let mut table = LastCard::new(
            &options,
            &seats,
            &mut Ctx {
                now,
                pick: &mut pick,
            },
        )
        .unwrap();
        assert_sound(&table);
        assert_nothing_hidden_shows(&table, &mut random);
        assert_moves_on(&table);
        for _ in 0..800 {
            let before = table.clone();
            let mut ctx = Ctx {
                now,
                pick: &mut pick,
            };
            let roll = random.below(100);
            let changed = match roll {
                0..3 => table
                    .join(PlayerId(random.below(12) as u32), &mut ctx)
                    .is_ok(),
                3..5 => {
                    let player = PlayerId(random.below(12) as u32);
                    let seated = table.seat(player).is_some();
                    table.leave(player, &mut ctx);
                    seated
                }
                5..15 => {
                    now += random.below(40_000) as u64;
                    ctx.now = now;
                    table.tick(&mut ctx)
                }
                _ => {
                    let chosen = match roll {
                        15..75 => sensible(&table, &mut random),
                        // Somebody shouts.
                        75..85 => table.forgot.and_then(|forgot| {
                            let by = random.of(&table.seats)?.player;
                            Some(if by == forgot {
                                (by, json!({ "do": "call" }))
                            } else {
                                (by, json!({ "do": "catch", "player": forgot }))
                            })
                        }),
                        _ => None,
                    };
                    let (player, action) = chosen.unwrap_or_else(|| {
                        let player = PlayerId(random.below(12) as u32);
                        let known = random.of(&table.seats).map(|seat| seat.player);
                        (
                            known.filter(|_| random.chance(80)).unwrap_or(player),
                            nonsense(&table, &mut random),
                        )
                    });
                    table.act(player, &action, &mut ctx).is_ok()
                }
            };
            assert_eq!(changed, table != before, "seed {seed}");
            assert!(table.turn >= before.turn);

            // A table that did not change has been checked already.
            if !changed {
                continue;
            }
            assert_sound(&table);
            assert_nothing_hidden_shows(&table, &mut random);
            assert_moves_on(&table);
            if let Some(Noted { event, .. }) = table.last.filter(|&last| before.last != Some(last))
            {
                let what = match event {
                    Event::Caught { .. } => Some("caught"),
                    Event::Called { .. } => Some("called"),
                    Event::Played {
                        card: Card::WildDrawFour,
                        ..
                    } => Some("wild draw four"),
                    _ => None,
                };
                if let Some(what) = what {
                    *happened.entry(what).or_default() += 1;
                }
            }
            if table.draw.len() > before.draw.len() && !before.discard.is_empty() && roll >= 5 {
                *happened.entry("reshuffled").or_default() += 1;
            }
            if let (
                Phase::Turn { .. },
                Phase::Over {
                    winner, match_won, ..
                },
            ) = (before.phase, table.phase)
            {
                let how = if winner.is_some() { "won" } else { "abandoned" };
                *happened.entry(how).or_default() += 1;
                *happened.entry("match").or_default() += u32::from(match_won);
            }
        }
    }
    for what in [
        "abandoned",
        "called",
        "caught",
        "match",
        "reshuffled",
        "wild draw four",
        "won",
    ] {
        assert!(happened.get(what) > Some(&0), "{what}: {happened:?}");
    }
    println!("{happened:?}");
}
