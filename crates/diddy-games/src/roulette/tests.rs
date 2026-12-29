use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::LazyLock;

use serde_json::{Value, json};

use super::layout::{Color, HIGHEST, Kind, Spot, color};
use super::table::{HISTORY, MAX_SPOTS, PAUSE_MS, SPIN_MS};
use super::*;
use crate::game::{GameKind, create};

const P: [PlayerId; 11] = [
    PlayerId(0),
    PlayerId(1),
    PlayerId(2),
    PlayerId(3),
    PlayerId(4),
    PlayerId(5),
    PlayerId(6),
    PlayerId(7),
    PlayerId(8),
    PlayerId(9),
    PlayerId(10),
];

const OUTSIDE: [Kind; 12] = [
    Kind::Dozen1,
    Kind::Dozen2,
    Kind::Dozen3,
    Kind::Column1,
    Kind::Column2,
    Kind::Column3,
    Kind::Red,
    Kind::Black,
    Kind::Even,
    Kind::Odd,
    Kind::Low,
    Kind::High,
];

const INSIDE: [(Kind, usize); 5] = [
    (Kind::Straight, 1),
    (Kind::Split, 2),
    (Kind::Street, 3),
    (Kind::Corner, 4),
    (Kind::Line, 6),
];

/// All ways to take `count` of the numbers, ascending.
fn combinations(count: usize) -> impl Iterator<Item = Vec<u8>> {
    let mut next = Some((0..count as u8).collect::<Vec<_>>());
    std::iter::from_fn(move || {
        let current = next.clone()?;
        next = (0..count)
            .rev()
            .find(|&i| current[i] < HIGHEST + 1 - (count - i) as u8)
            .map(|i| {
                let mut following = current.clone();
                following[i] += 1;
                for k in i + 1..count {
                    following[k] = following[k - 1] + 1;
                }
                following
            });
        Some(current)
    })
}

/// Every spot of the layout.
fn all_spots() -> Vec<Spot> {
    // Trying every set of six numbers takes a while: once for all tests.
    static SPOTS: LazyLock<Vec<Spot>> = LazyLock::new(|| {
        let inside = INSIDE.into_iter().flat_map(|(kind, count)| {
            combinations(count).filter_map(move |numbers| Spot::new(kind, &numbers))
        });
        let outside = OUTSIDE.into_iter().filter_map(|kind| Spot::new(kind, &[]));
        inside.chain(outside).collect()
    });
    SPOTS.clone()
}

fn listed(kind: Kind) -> Vec<Vec<u8>> {
    let spots = all_spots().into_iter().filter(|spot| spot.kind == kind);
    spots.map(Spot::numbers).collect()
}

fn parsed(text: &str) -> BTreeSet<Vec<u8>> {
    text.split_whitespace()
        .map(|spot| spot.split('-').map(|n| n.parse().expect(n)).collect())
        .collect()
}

fn set(spots: Vec<Vec<u8>>) -> BTreeSet<Vec<u8>> {
    let count = spots.len();
    let set: BTreeSet<_> = spots.into_iter().collect();
    assert_eq!(set.len(), count);
    set
}

#[test]
fn every_straight_split_street_corner_and_line() {
    let numbers = set(listed(Kind::Straight));
    assert_eq!(numbers.len(), 37);

    // 24 side by side, 33 one above the other, 3 with zero.
    let splits = set(listed(Kind::Split));
    assert_eq!(splits.len(), 60);
    assert_eq!(splits.iter().filter(|s| s[0] == 0).count(), 3);
    assert_eq!(splits.iter().filter(|s| s[1] - s[0] == 3).count(), 34);
    assert!(splits.is_superset(&parsed(
        "0-1 0-2 0-3 1-2 2-3 1-4 3-6 17-20 32-35 33-36 34-35 35-36"
    )));
    for wrong in ["3-4", "6-7", "33-34", "0-4", "1-3", "1-5", "36-37"] {
        assert!(splits.is_disjoint(&parsed(wrong)), "{wrong}");
    }

    let streets = set(listed(Kind::Street));
    let mut expected = parsed("0-1-2 0-2-3");
    expected.extend((0..12).map(|row| (1..=3).map(|n| 3 * row + n).collect()));
    assert_eq!(streets.len(), 14);
    assert_eq!(streets, expected);

    let corners = set(listed(Kind::Corner));
    let mut expected = parsed("0-1-2-3");
    for row in 0..11 {
        for left in [3 * row + 1, 3 * row + 2] {
            expected.insert(vec![left, left + 1, left + 3, left + 4]);
        }
    }
    assert_eq!(corners.len(), 23);
    assert_eq!(corners, expected);

    let lines = set(listed(Kind::Line));
    let expected = (0..11)
        .map(|row| (1..=6).map(|n| 3 * row + n).collect())
        .collect();
    assert_eq!(lines.len(), 11);
    assert_eq!(lines, expected);

    assert_eq!(all_spots().len(), 37 + 60 + 14 + 23 + 11 + 12);
}

#[test]
fn outside_bets_and_colors() {
    let covered = |kind: Kind| {
        let spot = Spot::new(kind, &[]).expect("a spot");
        (0..=HIGHEST).filter(|&n| spot.wins(n)).collect::<Vec<_>>()
    };
    let numbers = |wanted: fn(u8) -> bool| (1..=36).filter(|&n| wanted(n)).collect::<Vec<_>>();
    assert_eq!(covered(Kind::Dozen1), numbers(|n| n <= 12));
    assert_eq!(covered(Kind::Dozen2), numbers(|n| n > 12 && n <= 24));
    assert_eq!(covered(Kind::Dozen3), numbers(|n| n > 24));
    assert_eq!(
        covered(Kind::Column1),
        [1, 4, 7, 10, 13, 16, 19, 22, 25, 28, 31, 34]
    );
    assert_eq!(
        covered(Kind::Column2),
        [2, 5, 8, 11, 14, 17, 20, 23, 26, 29, 32, 35]
    );
    assert_eq!(
        covered(Kind::Column3),
        [3, 6, 9, 12, 15, 18, 21, 24, 27, 30, 33, 36]
    );
    let red = [
        1, 3, 5, 7, 9, 12, 14, 16, 18, 19, 21, 23, 25, 27, 30, 32, 34, 36,
    ];
    assert_eq!(covered(Kind::Red), red);
    assert_eq!(covered(Kind::Black), numbers(|n| color(n) == Color::Black));
    assert_eq!(covered(Kind::Black).len(), 18);
    assert_eq!(covered(Kind::Even), numbers(|n| n % 2 == 0));
    assert_eq!(covered(Kind::Odd), numbers(|n| n % 2 == 1));
    assert_eq!(covered(Kind::Low), numbers(|n| n <= 18));
    assert_eq!(covered(Kind::High), numbers(|n| n > 18));
    for kind in OUTSIDE {
        assert_eq!(Spot::new(kind, &[1]), None, "{kind:?}");
        assert!(!Spot::new(kind, &[]).expect("a spot").wins(0), "{kind:?}");
    }
    assert_eq!(color(0), Color::Green);
}

/// The numbers in the order given, without doubles, and none that is not on the wheel.
#[test]
fn what_is_not_a_spot() {
    assert!(Spot::new(Kind::Corner, &[5, 2, 4, 1]).is_some());
    assert_eq!(
        Spot::new(Kind::Split, &[20, 17]),
        Spot::new(Kind::Split, &[17, 20])
    );
    for (kind, numbers) in [
        (Kind::Straight, vec![]),
        (Kind::Straight, vec![37]),
        (Kind::Straight, vec![255]),
        (Kind::Straight, vec![1, 2]),
        (Kind::Split, vec![1, 1]),
        (Kind::Split, vec![3, 4]),
        (Kind::Split, vec![251, 254]),
        (Kind::Street, vec![1, 2, 2]),
        (Kind::Street, vec![2, 3, 4]),
        (Kind::Street, vec![0, 1, 3]),
        (Kind::Corner, vec![3, 4, 6, 7]),
        (Kind::Corner, vec![0, 1, 2, 4]),
        (Kind::Line, vec![2, 3, 4, 5, 6, 7]),
        (Kind::Line, vec![0, 1, 2, 3, 4, 5]),
        (Kind::Line, vec![1, 2, 3, 4, 5, 6, 7]),
        (Kind::Red, vec![1]),
    ] {
        assert_eq!(Spot::new(kind, &numbers), None, "{kind:?} {numbers:?}");
    }
}

/// Each spot on its own, one chip of each on every number: what wins, what it pays, and what
/// the bank keeps.
#[test]
fn payouts_over_all_numbers() {
    for spot in all_spots() {
        let (count, pays) = match spot.kind {
            Kind::Straight => (1, 35),
            Kind::Split => (2, 17),
            Kind::Street => (3, 11),
            Kind::Corner => (4, 8),
            Kind::Line => (6, 5),
            Kind::Dozen1 | Kind::Dozen2 | Kind::Dozen3 => (12, 2),
            Kind::Column1 | Kind::Column2 | Kind::Column3 => (12, 2),
            _ => (18, 1),
        };
        let at = format!("{spot:?}");
        assert_eq!(spot.kind.pays(), pays, "{at}");
        let mut back = 0;
        let mut wins = 0;
        for number in 0..=HIGHEST {
            let mut bench = Bench::new(1);
            bench.table().bet(0, spot, Chips(10)).expect("a bet");
            bench.ready(0);
            bench.spin_to(number);
            let view = bench.view();
            let won = view["winnings"][0]["won"].as_u64().expect("won");
            assert_eq!(view["winnings"][0]["bet"], 10, "{at}");
            assert_eq!(
                won,
                if spot.wins(number) {
                    10 * (pays + 1)
                } else {
                    0
                },
                "{at}"
            );
            assert_eq!(bench.stacks(), [990 + won], "{at}");
            back += won;
            wins += usize::from(spot.wins(number));
        }
        assert_eq!(wins, count, "{at}");
        // 37 chips of 10 come back as 36: the bank keeps 1 in 37.
        assert_eq!(back, 360, "{at}");
    }
}

/// A table as the host runs it, with the clock and the wheel in the hand of the test.
struct Bench {
    game: Roulette,
    now: u64,
    picks: VecDeque<usize>,
}

impl Bench {
    fn new(count: usize) -> Self {
        Self::with(&json!({}), count)
    }

    fn with(options: &Value, count: usize) -> Self {
        let options = Options::read(options).expect("sane");
        Self {
            game: Roulette(Table::new(options, &P[..count], 1_000)),
            now: 1_000,
            picks: VecDeque::new(),
        }
    }

    fn table(&mut self) -> &mut Table {
        &mut self.game.0
    }

    fn ctx<T>(&mut self, run: impl FnOnce(&mut Roulette, &mut Ctx<'_>) -> T) -> T {
        let picks = &mut self.picks;
        let mut pick = |n: usize| {
            assert_eq!(n, 37);
            picks.pop_front().unwrap_or(0)
        };
        let mut ctx = Ctx {
            now: self.now,
            pick: &mut pick,
        };
        run(&mut self.game, &mut ctx)
    }

    fn act(&mut self, player: usize, mut action: Value) -> Result<(), Refusal> {
        if let Some(fields) = action.as_object_mut() {
            fields.entry("round").or_insert(json!(self.game.0.round));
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

    fn bet(&mut self, player: usize, kind: &str, numbers: &[u8], amount: u64) {
        let action = json!({ "do": "bet", "kind": kind, "numbers": numbers, "amount": amount });
        assert_eq!(self.act(player, action), Ok(()), "{kind} {numbers:?}");
    }

    fn ready(&mut self, player: usize) {
        assert_eq!(self.act(player, json!({ "do": "ready" })), Ok(()));
    }

    fn refused(&mut self, player: usize, action: Value) -> Refusal {
        self.act(player, action).expect_err("refused")
    }

    fn tick(&mut self) -> bool {
        self.ctx(|game, ctx| game.tick(ctx))
    }

    /// Lets the time of this phase pass.
    fn time_out(&mut self) {
        self.now = self.game.0.deadline;
        assert!(self.tick());
    }

    /// From a closed betting to the result, with this number.
    fn spin_to(&mut self, number: u8) {
        // Betting is closed already, with another number.
        self.game.0.number = Some(number);
        assert_eq!(self.view()["phase"], "spinning");
        self.time_out();
        assert_eq!(self.view()["phase"], "result");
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

    fn phase(&self) -> String {
        self.view()["phase"].as_str().expect("phase").into()
    }

    fn stacks(&self) -> Vec<u64> {
        self.game.0.seats.iter().map(|seat| seat.stack.0).collect()
    }
}

#[test]
fn options() {
    assert_eq!(Options::read(&json!(null)), Ok(Options::default()));
    assert_eq!(Options::read(&json!({})), Ok(Options::default()));
    let chosen = json!({ "stack": 500, "min_chip": 1, "max_bet": 100, "bet_seconds": 60 });
    assert_eq!(
        Options::read(&chosen),
        Ok(Options {
            stack: 500,
            min_chip: 1,
            max_bet: 100,
            bet_seconds: 60
        })
    );
    for fine in [
        json!({ "stack": 10 }),
        json!({ "stack": 1_000_000, "min_chip": 1_000_000, "max_bet": 1_000_000 }),
        json!({ "min_chip": 1_000, "max_bet": 1_000 }),
        json!({ "bet_seconds": 5 }),
        json!({ "bet_seconds": 600 }),
    ] {
        assert!(Options::read(&fine).is_ok(), "{fine}");
    }
    for junk in [
        json!([1000, 5, 1000, 30]),
        json!(7),
        json!("roulette"),
        json!({ "seconds": 30 }),
        json!({ "stack": "100" }),
        json!({ "stack": -1 }),
        json!({ "stack": 1.5 }),
        json!({ "stack": 9 }),
        json!({ "stack": 1_000_001 }),
        json!({ "min_chip": 0 }),
        json!({ "stack": 10, "min_chip": 11 }),
        json!({ "min_chip": 1_001 }),
        json!({ "max_bet": 4 }),
        json!({ "max_bet": 1_000_001 }),
        json!({ "bet_seconds": 4 }),
        json!({ "bet_seconds": 601 }),
        json!({ "bet_seconds": u64::MAX }),
    ] {
        assert_eq!(Options::read(&junk), Err(Refusal::BadOptions), "{junk}");
    }
}

#[test]
fn a_table_opens_with_bets() {
    let mut pick = |_| 17;
    let mut ctx = Ctx {
        now: 500,
        pick: &mut pick,
    };
    let mut game = create(GameKind::Roulette, &json!({}), &P[..1], &mut ctx).expect("a table");
    assert_eq!(
        game.public(),
        json!({
            "round": 1,
            "phase": "betting",
            "deadline": 30_500,
            "options": { "stack": 1000, "min_chip": 5, "max_bet": 1000, "bet_seconds": 30 },
            "number": null,
            "color": null,
            "seats": [{ "player": 0, "stack": 1000, "bets": [], "ready": false,
                        "can_rebuy": false }],
            "winnings": [],
            "history": [],
        })
    );
    assert_eq!(game.private(P[0]), None);
    assert!(!game.tick(&mut ctx));

    let options = json!({ "stack": 5 });
    let refused = create(GameKind::Roulette, &options, &P[..1], &mut ctx).err();
    assert_eq!(refused, Some(Refusal::BadOptions));
}

#[test]
fn a_round() {
    let mut bench = Bench::new(2);
    bench.bet(0, "split", &[20, 17], 25);
    bench.bet(0, "red", &[], 10);
    bench.bet(1, "straight", &[17], 5);
    // The same spot adds up, in whatever order its numbers are given.
    bench.bet(0, "split", &[17, 20], 5);
    let view = bench.view();
    assert_eq!(
        view["seats"][0],
        json!({ "player": 0, "stack": 960, "ready": false, "can_rebuy": false,
                "bets": [["split", [17, 20], 30], ["red", [], 10]] })
    );
    assert_eq!(view["number"], Value::Null);
    bench.ready(0);
    assert_eq!(bench.phase(), "betting");
    assert_eq!(bench.view()["seats"][0]["ready"], true);
    assert_eq!(
        bench.refused(0, json!({ "do": "ready" })),
        Refusal::NotAllowed
    );
    bench.picks.push_back(17);
    bench.now = 5_000;
    bench.ready(1);
    let view = bench.view();
    assert_eq!(view["phase"], "spinning");
    assert_eq!(view["number"], 17);
    assert_eq!(view["color"], "black");
    assert_eq!(view["deadline"], 5_000 + SPIN_MS);
    // Public, but not paid yet.
    assert_eq!(view["winnings"], json!([]));
    assert_eq!(view["history"], json!([]));
    assert_eq!(bench.stacks(), [960, 995]);
    assert!(!bench.tick());
    bench.time_out();
    let view = bench.view();
    assert_eq!(view["phase"], "result");
    assert_eq!(view["number"], 17);
    assert_eq!(view["history"], json!([17]));
    assert_eq!(view["deadline"], 5_000 + SPIN_MS + PAUSE_MS);
    assert_eq!(
        view["winnings"],
        json!([{ "player": 0, "bet": 40, "won": 540 }, { "player": 1, "bet": 5, "won": 180 }])
    );
    assert_eq!(bench.stacks(), [1_500, 1_175]);
    // The chips still lie there.
    assert_eq!(view["seats"][1]["bets"], json!([["straight", [17], 5]]));
    assert!(!bench.tick());
    bench.time_out();
    let view = bench.view();
    assert_eq!(view["phase"], "betting");
    assert_eq!(view["round"], 2);
    assert_eq!(view["number"], Value::Null);
    assert_eq!(view["color"], Value::Null);
    assert_eq!(view["seats"][0]["bets"], json!([]));
    assert_eq!(view["seats"][0]["ready"], false);
    assert_eq!(view["winnings"].as_array().map(Vec::len), Some(2));
    assert_eq!(view["history"], json!([17]));
}

#[test]
fn zero_takes_the_outside_bets() {
    let mut bench = Bench::new(1);
    for name in [
        "dozen1", "dozen2", "dozen3", "column1", "column2", "column3", "red", "black", "even",
        "odd", "low", "high",
    ] {
        bench.bet(0, name, &[], 5);
    }
    bench.bet(0, "split", &[0, 3], 5);
    bench.bet(0, "street", &[0, 1, 2], 5);
    bench.bet(0, "corner", &[0, 1, 2, 3], 5);
    bench.picks.push_back(0);
    bench.ready(0);
    assert_eq!(bench.view()["color"], "green");
    bench.time_out();
    assert_eq!(
        bench.view()["winnings"],
        json!([{ "player": 0, "bet": 75, "won": 90 + 60 + 45 }])
    );
}

#[test]
fn what_refuses_a_bet() {
    let options = json!({ "stack": 100, "min_chip": 10, "max_bet": 60 });
    let mut bench = Bench::with(&options, 2);
    let red = |amount: u64| json!({ "do": "bet", "kind": "red", "amount": amount });
    assert_eq!(bench.refused(0, red(9)), Refusal::BetTooSmall);
    assert_eq!(bench.refused(0, red(0)), Refusal::BetTooSmall);
    assert_eq!(bench.refused(0, red(61)), Refusal::BetTooLarge);
    assert_eq!(bench.refused(0, red(u64::MAX)), Refusal::BetTooLarge);
    bench.bet(0, "red", &[], 50);
    assert_eq!(bench.refused(0, red(11)), Refusal::BetTooLarge);
    bench.bet(0, "low", &[], 10);
    assert_eq!(bench.refused(0, red(10)), Refusal::BetTooLarge);
    assert_eq!(bench.stacks(), [40, 100]);
    // Somebody else has their own limit.
    bench.bet(1, "red", &[], 60);

    let mut bench = Bench::with(&json!({ "stack": 100 }), 1);
    assert_eq!(bench.refused(0, red(101)), Refusal::NotEnoughChips);
    bench.bet(0, "red", &[], 100);
    assert_eq!(bench.refused(0, red(5)), Refusal::NotEnoughChips);

    let mut bench = Bench::new(1);
    let stranger = json!({ "do": "bet", "kind": "red", "amount": 5 });
    assert_eq!(bench.refused(5, stranger), Refusal::NotSeated);
    for junk in [
        json!(null),
        json!("ready"),
        json!([1, "ready"]),
        json!({ "do": "spin" }),
        json!({ "do": "ready", "round": "1" }),
        json!({ "do": "bet", "kind": "red" }),
        json!({ "do": "bet", "kind": "green", "amount": 5 }),
        json!({ "do": "bet", "kind": "split", "amount": 5 }),
        json!({ "do": "bet", "kind": "split", "numbers": [3, 4], "amount": 5 }),
        json!({ "do": "bet", "kind": "straight", "numbers": [37], "amount": 5 }),
        json!({ "do": "bet", "kind": "straight", "numbers": [-1], "amount": 5 }),
        json!({ "do": "bet", "kind": "straight", "numbers": [1000], "amount": 5 }),
        json!({ "do": "bet", "kind": "straight", "numbers": "1", "amount": 5 }),
        json!({ "do": "bet", "kind": "red", "amount": -5 }),
        json!({ "do": "bet", "kind": "red", "amount": 5.5 }),
    ] {
        assert_eq!(bench.refused(0, junk.clone()), Refusal::BadAction, "{junk}");
    }
    assert_eq!(
        bench.refused(0, json!({ "do": "clear" })),
        Refusal::NotAllowed
    );
    // A round that is over, or not there yet.
    for round in [0, 2] {
        for action in [
            json!({ "do": "bet", "round": round, "kind": "red", "amount": 5 }),
            json!({ "do": "ready", "round": round }),
            json!({ "do": "clear", "round": round }),
            json!({ "do": "rebuy", "round": round }),
        ] {
            assert_eq!(bench.refused(0, action), Refusal::NotAllowed);
        }
    }
    // Without a round it cannot be read.
    let result = bench.ctx(|game, ctx| game.act(P[0], &json!({ "do": "ready" }), ctx));
    assert_eq!(result, Err(Refusal::BadAction));
    // Nothing while the wheel turns or the result shows.
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    for _ in 0..2 {
        for action in [
            json!({ "do": "bet", "kind": "red", "amount": 5 }),
            json!({ "do": "clear" }),
            json!({ "do": "ready" }),
            json!({ "do": "rebuy" }),
        ] {
            assert_eq!(bench.refused(0, action), Refusal::NotAllowed);
        }
        bench.time_out();
    }
}

#[test]
fn twenty_spots_and_no_more() {
    let mut bench = Bench::with(&json!({ "max_bet": 10_000, "stack": 10_000 }), 1);
    for number in 0..MAX_SPOTS as u8 {
        bench.bet(0, "straight", &[number], 5);
    }
    let more = json!({ "do": "bet", "kind": "straight", "numbers": [30], "amount": 5 });
    assert_eq!(bench.refused(0, more.clone()), Refusal::NotAllowed);
    // More on a spot that has chips already is fine.
    bench.bet(0, "straight", &[3], 5);
    assert_eq!(bench.act(0, json!({ "do": "clear" })), Ok(()));
    assert_eq!(bench.stacks(), [10_000]);
    assert_eq!(bench.act(0, more), Ok(()));
}

#[test]
fn when_betting_closes() {
    // Ready without chips is sitting out; one bet and everybody ready spins.
    let mut bench = Bench::new(3);
    bench.ready(1);
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    assert_eq!(bench.phase(), "betting");
    bench.ready(2);
    assert_eq!(bench.phase(), "spinning");

    // Everybody sits out: the time runs on, then a new one starts without a spin.
    let mut bench = Bench::new(2);
    bench.ready(0);
    bench.ready(1);
    assert_eq!(bench.phase(), "betting");
    assert_eq!(bench.view()["round"], 1);
    assert!(!bench.tick());
    bench.time_out();
    let view = bench.view();
    assert_eq!(view["phase"], "betting");
    assert_eq!(view["round"], 2);
    assert_eq!(view["history"], json!([]));
    assert_eq!(view["deadline"], 61_000);
    assert_eq!(view["seats"][0]["ready"], false);
    // Once, not again and again.
    assert!(!bench.tick());

    // The time runs out with bets of one who was not ready.
    let mut bench = Bench::new(2);
    bench.bet(1, "red", &[], 5);
    bench.now = 30_999;
    assert!(!bench.tick());
    bench.time_out();
    assert_eq!(bench.phase(), "spinning");

    // Another bet or taking all back means not ready any more.
    let mut bench = Bench::new(2);
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    bench.bet(0, "red", &[], 5);
    assert_eq!(bench.view()["seats"][0]["ready"], false);
    bench.ready(0);
    assert_eq!(bench.act(0, json!({ "do": "clear" })), Ok(()));
    assert_eq!(bench.view()["seats"][0]["ready"], false);
    bench.ready(1);
    assert_eq!(bench.phase(), "betting");
}

#[test]
fn nobody_bet_clears_the_winnings() {
    let mut bench = Bench::new(1);
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    bench.time_out();
    bench.time_out();
    assert_eq!(bench.view()["winnings"].as_array().map(Vec::len), Some(1));
    bench.time_out();
    assert_eq!(bench.view()["winnings"], json!([]));
    assert_eq!(bench.view()["round"], 3);
}

#[test]
fn leaving() {
    // While bets are open the chips go along, so nothing of them spins.
    let mut bench = Bench::new(2);
    bench.bet(0, "red", &[], 5);
    bench.ready(1);
    bench.leave(0);
    assert_eq!(bench.phase(), "betting");
    bench.time_out();
    assert_eq!(bench.phase(), "betting");
    assert_eq!(bench.view()["round"], 2);

    // The one everybody waited for leaves: it spins at once.
    let mut bench = Bench::new(3);
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    bench.ready(1);
    bench.leave(2);
    assert_eq!(bench.phase(), "spinning");

    // After that the bets are lost, and the spin goes on even if nobody is left.
    let mut bench = Bench::new(2);
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    bench.ready(1);
    bench.leave(0);
    bench.leave(1);
    assert_eq!(bench.phase(), "spinning");
    bench.time_out();
    assert_eq!(bench.view()["winnings"], json!([]));
    assert_eq!(bench.view()["history"].as_array().map(Vec::len), Some(1));
    bench.time_out();
    assert_eq!(bench.phase(), "betting");

    // In the result the leaver's line goes too.
    let mut bench = Bench::new(2);
    bench.bet(0, "red", &[], 5);
    bench.bet(1, "red", &[], 5);
    bench.ready(0);
    bench.ready(1);
    bench.time_out();
    bench.leave(0);
    assert_eq!(
        bench.view()["winnings"],
        json!([{ "player": 1, "bet": 5, "won": 0 }])
    );
    // Somebody unknown.
    bench.leave(9);
}

#[test]
fn coming_back_gives_the_old_stack_and_not_a_new_one() {
    let mut bench = Bench::new(2);
    // Lost chips stay lost.
    bench.bet(0, "red", &[], 100);
    bench.ready(0);
    bench.ready(1);
    bench.leave(0);
    assert_eq!(bench.join(0), Ok(()));
    assert_eq!(bench.stacks(), [1_000, 900]);
    // Chips that never spun come along.
    bench.time_out();
    bench.time_out();
    bench.bet(0, "red", &[], 50);
    bench.leave(0);
    assert_eq!(bench.join(0), Ok(()));
    assert_eq!(bench.stacks(), [1_000, 900]);
}

#[test]
fn joining() {
    let mut bench = Bench::new(2);
    assert_eq!(bench.join(1), Err(Refusal::AlreadySeated));
    bench.bet(0, "red", &[], 5);
    bench.ready(0);
    bench.ready(1);
    assert_eq!(bench.join(2), Ok(()));
    assert_eq!(bench.view()["seats"][2]["stack"], 1_000);
    let action = json!({ "do": "bet", "kind": "red", "amount": 5 });
    assert_eq!(bench.refused(2, action.clone()), Refusal::NotAllowed);
    bench.time_out();
    bench.time_out();
    assert_eq!(bench.act(2, action), Ok(()));
    for player in 3..10 {
        assert_eq!(bench.join(player), Ok(()));
    }
    assert_eq!(bench.join(10), Err(Refusal::TableFull));
    bench.leave(4);
    assert_eq!(bench.join(10), Ok(()));
}

#[test]
fn buying_chips_again() {
    let options = json!({ "stack": 20, "min_chip": 8, "max_bet": 100 });
    let mut bench = Bench::with(&options, 2);
    let rebuy = json!({ "do": "rebuy" });
    assert_eq!(bench.refused(0, rebuy.clone()), Refusal::NotAllowed);
    bench.bet(0, "red", &[], 15);
    // Five left, but chips on the table.
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], false);
    assert_eq!(bench.refused(0, rebuy.clone()), Refusal::NotAllowed);
    bench.ready(0);
    bench.picks.push_back(0);
    bench.ready(1);
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], false);
    bench.time_out();
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], false);
    assert_eq!(bench.refused(0, rebuy.clone()), Refusal::NotAllowed);
    bench.time_out();
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], true);
    // Sitting out, then buying: they are asked again.
    bench.ready(0);
    assert_eq!(bench.act(0, rebuy.clone()), Ok(()));
    assert_eq!(bench.view()["seats"][0]["stack"], 20);
    assert_eq!(bench.view()["seats"][0]["ready"], false);
    assert_eq!(bench.view()["seats"][0]["can_rebuy"], false);
    assert_eq!(bench.refused(0, rebuy), Refusal::NotAllowed);
}

#[test]
fn twelve_numbers_are_kept() {
    let mut bench = Bench::new(1);
    for number in 0..15 {
        bench.bet(0, "red", &[], 5);
        bench.picks.push_back(number);
        bench.ready(0);
        bench.time_out();
        bench.time_out();
    }
    let history = bench.view()["history"].clone();
    assert_eq!(history, json!((3..15).collect::<Vec<_>>()));
    assert_eq!(history.as_array().map(Vec::len), Some(HISTORY));
}

/// Ten players, twenty of the longest spots each, the largest numbers and a full history.
#[test]
fn the_view_stays_small() {
    let options = json!({ "stack": 1_000_000, "min_chip": 1, "max_bet": 1_000_000 });
    let mut bench = Bench::with(&options, 10);
    let mut spots = all_spots();
    spots.sort_by_key(|spot| {
        std::cmp::Reverse(json!([spot.kind, spot.numbers()]).to_string().len())
    });
    bench.table().history = vec![36; HISTORY];
    for seat in 0..10 {
        bench.table().seats[seat].stack = Chips(u64::MAX);
        for (at, &spot) in spots.iter().take(MAX_SPOTS).enumerate() {
            // As long as amounts get under the limit of all together.
            let amount = if at == 0 { 500_000 } else { 26_000 };
            bench.table().bet(seat, spot, Chips(amount)).expect("a bet");
        }
        bench.table().seats[seat].stack = Chips(u64::MAX);
    }
    let mut largest = 0;
    for _ in 0..3 {
        largest = largest.max(bench.view().to_string().len());
        bench.time_out();
    }
    assert!(largest < 12 * 1024, "{largest} bytes");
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

/// A move the public view offers, or something close to it.
fn some_move(view: &Value, spots: &[Spot], random: &mut Random) -> Value {
    let round = view["round"].as_u64().unwrap_or_default();
    let spot = spots[random.below(spots.len())];
    let min = view["options"]["min_chip"].as_u64().unwrap_or_default();
    let amount = [min, min * 2, min * 7, 1 + random.below(300) as u64][random.below(4)];
    match random.below(9) {
        0 => json!({ "do": "clear", "round": round }),
        1 | 2 => json!({ "do": "ready", "round": round }),
        3 => json!({ "do": "rebuy", "round": round }),
        _ => json!({ "do": "bet", "round": round, "kind": spot.kind,
                     "numbers": spot.numbers(), "amount": amount }),
    }
}

fn junk(view: &Value, random: &mut Random) -> Value {
    let round = view["round"].as_u64().unwrap_or_default();
    let numbers = [0, 1, 4, 36, 37, 255, 1_000_000, u64::MAX];
    let number = numbers[random.below(numbers.len())];
    let rounds = [round, round.wrapping_sub(1), round + 1, number];
    let round = rounds[random.below(rounds.len())];
    let words = ["bet", "clear", "ready", "rebuy", "spin", "", "red", "split"];
    let word = words[random.below(words.len())];
    match random.below(6) {
        0 => json!(null),
        1 => json!([number, "ready"]),
        2 => json!({ "do": number }),
        3 => json!({ "do": word }),
        4 => json!({ "do": word, "round": round }),
        _ => json!({ "do": "bet", "round": round, "kind": word,
                     "numbers": [number, numbers[random.below(numbers.len())]],
                     "amount": numbers[random.below(numbers.len())] }),
    }
}

/// Per player: what they own, on the table or not.
pub(super) fn worth(table: &Table) -> BTreeMap<PlayerId, u64> {
    let in_play = table.phase != Phase::Result;
    let kept = table
        .balances
        .iter()
        .map(|(&player, chips)| (player, chips.0));
    let seated = table.seats.iter().map(|seat| {
        let staked = if in_play { seat.staked().0 } else { 0 };
        (seat.player, seat.stack.0 + staked)
    });
    kept.chain(seated).collect()
}

/// What always holds, whatever has happened.
fn check_table(table: &Table, view: &Value, at: &str) {
    let options = table.options;
    assert!(table.seats.len() <= 10, "{at}");
    assert!(table.history.len() <= HISTORY, "{at}");
    assert_eq!(
        view["number"].is_null(),
        table.phase == Phase::Betting,
        "{at}"
    );
    assert_eq!(view["number"], json!(table.number), "{at}");
    if table.phase == Phase::Betting {
        let all_ready = table.seats.iter().all(|seat| seat.ready);
        let some_bet = table.seats.iter().any(|seat| !seat.bets.is_empty());
        assert!(!(all_ready && some_bet), "{at}: {table:?}");
    } else {
        let buys = (0..table.seats.len()).any(|seat| table.can_rebuy(seat));
        assert!(!buys, "{at}");
    }
    for seat in &table.seats {
        assert!(seat.staked().0 <= options.max_bet, "{at}");
        assert!(seat.bets.len() <= MAX_SPOTS, "{at}");
        assert!(
            seat.bets.iter().all(|bet| bet.amount.0 >= options.min_chip),
            "{at}"
        );
        let spots: Vec<_> = seat.bets.iter().map(|bet| bet.spot).collect();
        for (i, spot) in spots.iter().enumerate() {
            assert!(!spots[..i].contains(spot), "{at}: twice on {spot:?}");
        }
    }
    assert!(view.to_string().len() < 12 * 1024, "{at}");
    // There is always a way on.
    let mut later = table.clone();
    let mut pick = |n: usize| n - 1;
    let mut ctx = Ctx {
        now: table.deadline,
        pick: &mut pick,
    };
    assert!(later.tick(&mut ctx), "{at}");
    assert!(
        later.phase != table.phase || later.round > table.round,
        "{at}"
    );
    assert!(later.deadline > ctx.now, "{at}");
}

#[test]
fn random_play() {
    let spots = all_spots();
    let (mut spins, mut wins, mut rebuys, mut leaves, mut joins, mut empty) = (0, 0, 0, 0, 0, 0);
    for seed in 0..16 {
        let mut random = Random(seed);
        let min_chip = 1 + random.below(20) as u64;
        let stack = 10.max(min_chip) + random.below(300) as u64;
        let options = json!({ "stack": stack, "min_chip": min_chip,
                              "max_bet": min_chip + random.below(500) as u64,
                              "bet_seconds": 5 + random.below(30) });
        let options = Options::read(&options).expect("sane");
        let count = 1 + random.below(10);
        let mut wheel = Random(seed ^ 0xdead_beef);
        let mut pick = |n: usize| wheel.below(n);
        let mut now = 1_000_u64;
        let players: Vec<PlayerId> = (0..count as u32).map(PlayerId).collect();
        let mut game = Roulette(Table::new(options, &players, now));

        let mut view = game.public();
        check_table(&game.0, &view, "new table");
        for step in 0..600 {
            let at = format!("seed {seed}, step {step}");
            let before = format!("{:?}", game.0);
            let table_before = game.0.clone();
            let mut expected = worth(&game.0);
            let somebody = PlayerId(random.below(12) as u32);
            let mut ctx = Ctx {
                now,
                pick: &mut pick,
            };
            let mut refused = false;
            let mut idle = false;
            match random.below(100) {
                0..=59 => {
                    let seats = &game.0.seats;
                    if !seats.is_empty() {
                        let player = seats[random.below(seats.len())].player;
                        let action = some_move(&view, &spots, &mut random);
                        let result = game.act(player, &action, &mut ctx);
                        refused = result.is_err();
                        if result.is_ok() && action["do"] == "rebuy" {
                            expected.insert(player, stack);
                            rebuys += 1;
                        }
                    }
                }
                60..=74 => {
                    let action = junk(&view, &mut random);
                    let result = game.act(somebody, &action, &mut ctx);
                    refused = result.is_err();
                    if result.is_ok() && action["do"] == "rebuy" {
                        expected.insert(somebody, stack);
                    }
                }
                75..=79 => match game.join(somebody, &mut ctx) {
                    Ok(()) => {
                        expected.entry(somebody).or_insert(stack);
                        joins += 1;
                    }
                    Err(_) => refused = true,
                },
                80..=83 => {
                    game.leave(somebody, &mut ctx);
                    // Only the wheel takes chips: while it turns, the bets stay with the bank.
                    if table_before.phase == Phase::Spinning
                        && let Some(seat) = table_before.seat_of(somebody)
                    {
                        expected.insert(somebody, table_before.seats[seat].stack.0);
                    }
                    leaves += 1;
                }
                _ => {
                    now += [0, 1_000, 6_000, 6_000, 30_000][random.below(5)];
                    ctx.now = now;
                    let changed = game.tick(&mut ctx);
                    assert_eq!(changed, format!("{:?}", game.0) != before, "{at}");
                    idle = !changed;
                }
            }
            if refused {
                assert_eq!(format!("{:?}", game.0), before, "{at}");
                assert_eq!(game.public(), view, "{at}");
            }
            // The spin pays: stacks change by exactly what the table of payouts says.
            if table_before.phase == Phase::Spinning && game.0.phase == Phase::Result {
                let number = game.0.number.expect("a number");
                for seat in &game.0.seats {
                    let paid: u64 = seat
                        .bets
                        .iter()
                        .filter(|bet| bet.spot.wins(number))
                        .map(|bet| bet.amount.0 * (bet.spot.kind.pays() + 1))
                        .sum();
                    // Stack without the chips on the table, then what comes back.
                    let was = table_before
                        .seats
                        .iter()
                        .find(|s| s.player == seat.player)
                        .expect("seated");
                    assert_eq!(seat.stack.0, was.stack.0 + paid, "{at}");
                    expected.insert(seat.player, was.stack.0 + paid);
                    wins += usize::from(paid > 0);
                }
                spins += 1;
            }
            // A new betting time straight from the last one.
            empty += usize::from(
                game.0.round > table_before.round && table_before.phase == Phase::Betting,
            );
            assert_eq!(worth(&game.0), expected, "{at}: {before}\n{:?}", game.0);
            // A table that did not change has been checked already.
            if !refused && !idle {
                view = game.public();
                check_table(&game.0, &view, &at);
            }
        }

        // Left alone, the table keeps going and pays what spins.
        for _ in 0..6 {
            now = game.0.deadline;
            assert!(
                game.tick(&mut Ctx {
                    now,
                    pick: &mut pick
                }),
                "seed {seed}"
            );
        }
    }
    // The test is worth nothing if it does not get there.
    assert!(
        spins > 100 && wins > 30 && rebuys > 20 && leaves > 200 && joins > 100,
        "{spins} spins, {wins} wins, {rebuys} rebuys, {leaves} leaves, {joins} joins, \
         {empty} without bets"
    );
    assert!(empty > 25, "{empty} without bets");
}
