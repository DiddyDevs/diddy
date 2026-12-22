use super::*;

const A: PlayerId = PlayerId(1);
const B: PlayerId = PlayerId(2);

macro_rules! ctx {
    ($now:expr) => {
        Ctx {
            now: $now,
            pick: &mut |n| n - 1,
        }
    };
}

fn stacked(players: &[PlayerId], cards: &str) -> Blackjack {
    let mut game = Blackjack::new(&Value::Null, players, &mut ctx!(0)).expect("defaults");
    game.shoe = cards
        .split_whitespace()
        .map(|s| s.parse().expect("card"))
        .collect();
    game
}

fn bet(round: u64, amount: u64) -> Value {
    json!({"do":"bet","round":round,"amount":amount})
}

fn solo(cards: &str) -> Blackjack {
    let mut g = stacked(&[A], cards);
    g.act(A, &bet(1, 11), &mut ctx!(0)).expect("bet");
    g
}

fn play(g: &mut Blackjack, kind: &str) {
    let (i, _) = g.active().expect("turn");
    g.act(
        g.seats[i].player,
        &json!({"do":kind,"turn":g.turn}),
        &mut ctx!(10),
    )
    .expect("legal move");
}

fn refused(g: &mut Blackjack, p: PlayerId, msg: Value, reason: Refusal) {
    let before = g.clone();
    assert_eq!(g.act(p, &msg, &mut ctx!(10)), Err(reason));
    assert_eq!(*g, before);
}

#[test]
fn options_and_limits() {
    assert_eq!(Options::read(&json!({})), Ok(Options::default()));
    assert_eq!(Options::read(&Value::Null), Ok(Options::default()));
    for options in [
        json!([]),
        json!(false),
        json!({"extra":1}),
        json!({"stack":9}),
        json!({"stack":1000001}),
        json!({"stack":50,"min_bet":51}),
        json!({"min_bet":0}),
        json!({"max_bet":9}),
        json!({"max_bet":1000001}),
        json!({"min_bet":1.5}),
        json!({"bet_seconds":4}),
        json!({"bet_seconds":601}),
        json!({"move_seconds":4}),
        json!({"move_seconds":601}),
    ] {
        assert_eq!(
            Options::read(&options),
            Err(Refusal::BadOptions),
            "{options}"
        );
    }
    let mut g = Blackjack::new(
        &json!({"stack":10,"min_bet":1,"max_bet":1000000,"bet_seconds":5,"move_seconds":600}),
        &[A, B],
        &mut ctx!(1),
    )
    .expect("bounds");
    assert_eq!(g.deadline, 5001);
    refused(&mut g, A, bet(1, 11), Refusal::NotEnoughChips);
    refused(&mut g, A, bet(1, 0), Refusal::BetTooSmall);
    refused(&mut g, A, bet(1, 1000001), Refusal::BetTooLarge);
    g.act(A, &bet(1, 10), &mut ctx!(2)).expect("all in");
    refused(
        &mut g,
        A,
        json!({"do":"rebuy","round":1}),
        Refusal::NotAllowed,
    );
    g.act(B, &json!({"do":"skip","round":1}), &mut ctx!(3))
        .expect("skip");
    assert_eq!(g.deadline, 600003);
    assert_eq!(g.public()["to_act"]["moves"], json!(["hit", "stand"]));
}

#[test]
fn empty_periods_do_not_spin_or_deal() {
    let mut g = Blackjack::new(&Value::Null, &[A], &mut ctx!(1)).expect("defaults");
    let shoe = g.shoe.clone();
    assert_eq!(shoe.len(), 312);
    assert!(!g.tick(&mut ctx!(20000)));
    assert!(g.tick(&mut ctx!(20001)));
    assert!(!g.tick(&mut ctx!(20001)));
    assert_eq!(g.round, 2);
    g.act(A, &json!({"do":"skip","round":2}), &mut ctx!(21000))
        .expect("skip");
    assert_eq!((g.round, g.deadline), (3, 41000));
    assert_eq!(g.shoe, shoe);
    assert!(g.bank.is_empty());
    for msg in [
        bet(2, 10),
        json!({"do":"skip","round":2}),
        json!({"do":"rebuy","round":2}),
    ] {
        refused(&mut g, A, msg, Refusal::NotYourTurn);
    }
}

#[test]
fn shoe_cut_and_emergency_refill() {
    for count in [77, 78] {
        let mut g = stacked(&[A], "");
        g.shoe = Deck::new(6);
        g.shoe.deal_many(312 - count);
        g.tick(&mut ctx!(20000));
        assert_eq!(g.shoe.len(), if count == 77 { 312 } else { 78 });
    }
    let mut g = solo("2s 9s 3d 8h");
    play(&mut g, "hit");
    assert_eq!(g.shoe.len(), 311);
}

#[test]
fn bets_close_together_or_by_clock() {
    let mut g = stacked(&[A, B, PlayerId(3)], "2h 4h As 3c 5d 6s");
    g.act(B, &bet(1, 500), &mut ctx!(1)).expect("bet");
    g.act(A, &bet(1, 10), &mut ctx!(2)).expect("bet");
    assert_eq!(g.phase, Phase::Betting);
    assert!(g.bank.is_empty());
    refused(&mut g, B, bet(1, 20), Refusal::NotAllowed);
    assert!(g.tick(&mut ctx!(20000)));
    assert_eq!(g.seats[2].state, State::Out);
    assert_eq!(
        g.public()["seats"][0]["hands"][0]["cards"],
        json!(["2h", "3c"])
    );
    assert_eq!(
        g.public()["bank"],
        json!({"cards":["As",null],"value":11,"soft":true})
    );
    assert_eq!(g.private(A), None);
    assert_eq!(g.active(), Some((0, 0)));
    refused(
        &mut g,
        B,
        json!({"do":"hit","turn":1}),
        Refusal::NotYourTurn,
    );
    assert!(!g.tick(&mut ctx!(39999)));
    assert!(g.tick(&mut ctx!(40000)));
    assert_eq!(g.active(), Some((1, 0)));
    assert!(g.seats[0].hands[0].stood);
    assert!(g.tick(&mut ctx!(60000)));
    assert_eq!(g.phase, Phase::Over);
    assert_eq!(
        g.public()["bank"],
        json!({"cards":["As","6s"],"value":17,"soft":true})
    );
    assert!(!g.tick(&mut ctx!(66999)));
    assert!(g.tick(&mut ctx!(67000)));
    assert!(
        g.seats
            .iter()
            .all(|s| s.state == State::Betting && s.hands.is_empty())
    );
}

#[test]
fn naturals_and_peek() {
    for (cards, outcome, stack) in [
        ("As 4d Ks 9s", "blackjack", 1016),
        ("Ah Ts Js Ac", "draw", 1000),
        ("Tc Ad Qd Jh", "loss", 989),
        ("8h Kc 8c As", "loss", 989),
    ] {
        let g = solo(cards);
        assert_eq!(g.phase, Phase::Over);
        assert_eq!(g.bank.len(), 2);
        assert_eq!(g.seats[0].stack, Chips(stack));
        assert_eq!(
            g.public()["seats"][0]["hands"][0]["result"]["outcome"],
            outcome
        );
    }
}

#[test]
fn bank_draws_to_all_seventeens_and_skips_busts() {
    for (cards, count, stack) in [
        ("Ts As 9d 6c", 2, 1011),
        ("9s 7s 8h Td", 2, 1000),
        ("9s 6s 8h Td 2c", 3, 989),
        ("9s 6s 8h Td Jd", 3, 1011),
        ("9s As 8h 5d 9c 2h", 4, 1000),
    ] {
        let mut g = solo(cards);
        play(&mut g, "stand");
        assert_eq!(g.bank.len(), count);
        assert_eq!(g.seats[0].stack, Chips(stack));
    }
    let mut g = solo("Ks 4d 9h 7c 3c");
    play(&mut g, "hit");
    assert_eq!(g.bank.len(), 2);
    assert_eq!(g.public()["seats"][0]["hands"][0]["state"], "bust");
    assert_eq!(g.seats[0].stack, Chips(989));
}

#[test]
fn aces_change_value_and_21_stands() {
    let mut g = solo("As 8s Ah Tc 9h");
    assert_eq!(score(&g.seats[0].hands[0].cards), (12, true));
    play(&mut g, "hit");
    assert_eq!(g.phase, Phase::Over);
    assert_eq!(g.seats[0].stack, Chips(1011));
    let mut g = solo("As 8s 6h Tc 7h");
    play(&mut g, "hit");
    assert_eq!(score(&g.seats[0].hands[0].cards), (14, false));
    assert_eq!(g.turn, 2);
    for kind in ["hit", "stand", "double", "split"] {
        refused(&mut g, A, json!({"do":kind,"turn":1}), Refusal::NotYourTurn);
    }
    refused(
        &mut g,
        A,
        json!({"do":"double","turn":2}),
        Refusal::NotAllowed,
    );
}

#[test]
fn splits_and_doubles() {
    let mut g = solo("Ks 9s Qh Tc 2h As 8h");
    play(&mut g, "split");
    assert_eq!(g.active(), Some((0, 0)));
    assert_eq!(g.seats[0].stack, Chips(978));
    play(&mut g, "double");
    assert_eq!(g.phase, Phase::Over);
    let hands = &g.seats[0].hands;
    assert_eq!(hands[0].cards.len(), 3);
    assert_eq!(hands[0].bet, Chips(22));
    assert!(!hands[1].blackjack());
    assert_eq!(g.seats[0].stack, Chips(1033));
    let mut g = solo("As 9s Ah Tc Jh Ac");
    play(&mut g, "split");
    assert_eq!(g.phase, Phase::Over);
    assert_eq!(g.seats[0].stack, Chips(1000));
    assert!(
        g.seats[0]
            .hands
            .iter()
            .all(|h| h.cards.len() == 2 && !h.blackjack())
    );
}

#[test]
fn four_hands_get_separate_turns() {
    let mut g = solo("8s 7s 8d Tc 8c 2s 8h 3s 8s 4s");
    for _ in 0..3 {
        play(&mut g, "split");
    }
    refused(
        &mut g,
        A,
        json!({"do":"split","turn":4}),
        Refusal::NotAllowed,
    );
    for h in 0..4 {
        assert_eq!(g.active(), Some((0, h)));
        assert_eq!(g.turn, 4 + h as u64);
        play(&mut g, "stand");
    }
    assert_eq!(g.seats[0].stack, Chips(956));
}

#[test]
fn broke_players_can_replace_their_stack_only_before_betting() {
    let mut g = stacked(&[A], "Ks 9s 8s Tc");
    g.seats[0].stack = Chips(15);
    let rebuy = json!({"do":"rebuy","round":1});
    refused(&mut g, A, rebuy.clone(), Refusal::NotAllowed);
    g.act(A, &bet(1, 10), &mut ctx!(0)).expect("bet");
    refused(&mut g, A, rebuy.clone(), Refusal::NotYourTurn);
    play(&mut g, "stand");
    refused(&mut g, A, rebuy.clone(), Refusal::NotYourTurn);
    g.tick(&mut ctx!(g.deadline));
    refused(&mut g, A, rebuy, Refusal::NotYourTurn);
    assert_eq!(g.public()["seats"][0]["can_rebuy"], true);
    g.act(A, &json!({"do":"rebuy","round":2}), &mut ctx!(8000))
        .expect("rebuy");
    assert_eq!(g.seats[0].stack, Chips(1000));
    assert_eq!(g.seats[0].state, State::Betting);
}

#[test]
fn leave_refunds_before_deal_and_forfeits_afterwards() {
    let mut g = stacked(&[A, B], "Ks 8s Qh 9c 7d 8h");
    g.act(A, &bet(1, 30), &mut ctx!(1)).expect("bet");
    g.leave(A, &mut ctx!(3));
    g.join(A, &mut ctx!(4)).expect("back");
    assert_eq!(g.seats[1].stack, Chips(1000));
    assert_eq!(g.seats[1].state, State::Waiting);
    g.act(B, &bet(1, 10), &mut ctx!(4)).expect("bet");
    play(&mut g, "split");
    g.leave(B, &mut ctx!(20));
    assert_eq!(g.phase, Phase::Over);
    assert_eq!(g.seats[0].state, State::Left);
    g.join(B, &mut ctx!(21)).expect("back");
    assert_eq!(g.seats[0].stack, Chips(980));
    assert_eq!(g.seats[0].state, State::Waiting);
    g.tick(&mut ctx!(g.deadline));
    assert!(g.seats.iter().all(|s| s.state == State::Betting));
}

#[test]
fn malformed_messages_and_capacity() {
    let mut g = solo("7d 6h 4s Tc");
    for msg in [
        json!(null),
        json!([]),
        json!({"do":"stand"}),
        json!({"do":"hit","turn":-1}),
        bet(1, 0).to_string().into(),
        json!({"do":"bet","round":1,"amount":1.5}),
        json!({"do":"insurance","turn":1}),
    ] {
        refused(&mut g, A, msg, Refusal::BadAction);
    }
    refused(
        &mut g,
        B,
        json!({"do":"stand","turn":1}),
        Refusal::NotSeated,
    );
    assert_eq!(g.join(A, &mut ctx!(0)), Err(Refusal::AlreadySeated));
    for n in 2..=7 {
        g.join(PlayerId(n), &mut ctx!(0)).expect("room");
    }
    assert_eq!(g.join(PlayerId(8), &mut ctx!(0)), Err(Refusal::TableFull));
    assert_eq!(g.seats[1].state, State::Waiting);
    g.leave(A, &mut ctx!(2));
    g.join(PlayerId(8), &mut ctx!(3)).expect("free seat");
    assert_eq!(g.seats.len(), 7);
}

// Independent accounting. Only accepted actions debit a player. Only the cards
// and stakes determine credits, never the game's reported result.
fn payout(hand: &Hand, seat: &Seat, bank: &[Card]) -> u64 {
    let total = |cards: &[Card]| {
        let mut sum = 0;
        let mut aces = 0;
        for card in cards {
            match card.rank.letter() {
                'A' => {
                    sum += 11;
                    aces += 1;
                }
                digit => sum += digit.to_digit(10).unwrap_or(10),
            }
        }
        while sum > 21 && aces > 0 {
            sum -= 10;
            aces -= 1;
        }
        sum
    };
    let (mine, theirs) = (total(&hand.cards), total(bank));
    let natural = seat.hands.len() == 1 && hand.cards.len() == 2 && mine == 21;
    let stake = hand.bet.0;
    if seat.state == State::Left || mine > 21 {
        0
    } else if theirs == 21 && bank.len() == 2 {
        if natural { stake } else { 0 }
    } else if natural {
        stake + stake * 3 / 2
    } else if theirs > 21 || mine > theirs {
        2 * stake
    } else if mine == theirs {
        stake
    } else {
        0
    }
}

#[test]
fn random_play() {
    for seed in 1..=48 {
        let mut rng = seed as u64;
        let mut pick = |n: usize| {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            (rng >> 32) as usize % n
        };
        let mut ctx = Ctx {
            now: 0,
            pick: &mut pick,
        };
        let mut g = Blackjack::new(&Value::Null, &[A, B], &mut ctx).expect("defaults");
        let mut stacks = [1000u64; 9];
        let mut since_round = 0;
        for step in 0..1000 {
            let before = g.clone();
            let player = PlayerId((ctx.pick)(9) as u32);
            let mut action = None;
            match (ctx.pick)(16) {
                0 => {
                    if g.join(player, &mut ctx).is_err() {
                        assert_eq!(before, g);
                    }
                }
                1 => {
                    if let Some(s) = g
                        .seats
                        .iter()
                        .find(|s| s.player == player && s.state == State::Bet)
                    {
                        stacks[player.0 as usize] += s.bet.0;
                    }
                    g.leave(player, &mut ctx);
                }
                2 => {
                    action = Some((
                        player,
                        [
                            json!(false),
                            bet(g.round, u64::MAX),
                            json!({"do":"hit","turn":0}),
                            json!({"do":"skip","round":0}),
                        ][(ctx.pick)(4)]
                        .clone(),
                        false,
                    ))
                }
                3 => {
                    assert!(!g.tick(&mut ctx));
                    assert_eq!(before, g);
                }
                n => {
                    if n >= 6
                        && let Some((i, h)) = g.active()
                    {
                        let seat = &g.seats[i];
                        let moves = seat.hands[h].moves(seat.stack, seat.hands.len());
                        action = Some((
                            seat.player,
                            json!({"do":moves[(ctx.pick)(moves.len())],"turn":g.turn}),
                            true,
                        ));
                    } else if n >= 6
                        && let Some(s) = g.seats.iter().find(|s| s.state == State::Betting)
                    {
                        let msg = if s.stack.0 < 10 {
                            json!({"do":"rebuy","round":g.round})
                        } else if (ctx.pick)(8) == 0 {
                            json!({"do":"skip","round":g.round})
                        } else {
                            bet(
                                g.round,
                                10 + (ctx.pick)(s.stack.0.min(500) as usize - 9) as u64,
                            )
                        };
                        action = Some((s.player, msg, true));
                    } else {
                        ctx.now = g.deadline;
                        assert!(g.tick(&mut ctx));
                    }
                }
            }
            if let Some((p, msg, legal)) = action {
                assert_eq!(
                    g.act(p, &msg, &mut ctx).is_ok(),
                    legal,
                    "{seed}/{step} {msg}"
                );
                if !legal {
                    assert_eq!(g, before);
                } else {
                    let stack = &mut stacks[p.0 as usize];
                    match msg["do"].as_str() {
                        Some("bet") => *stack -= msg["amount"].as_u64().expect("amount"),
                        Some("split" | "double") => {
                            let (i, h) = before.active().expect("turn");
                            *stack -= before.seats[i].hands[h].bet.0;
                        }
                        Some("rebuy") => *stack = 1000,
                        _ => {}
                    }
                }
            }
            if g.phase == Phase::Over && before.phase != Phase::Over {
                for s in &g.seats {
                    for h in &s.hands {
                        let amount = payout(h, s, &g.bank);
                        assert_eq!(h.result.expect("paid").payout.0, amount);
                        stacks[s.player.0 as usize] += amount;
                    }
                }
            }
            for s in &g.seats {
                assert_eq!(s.stack.0, stacks[s.player.0 as usize], "{seed}/{step}");
            }
            assert!(g.deadline > ctx.now);
            assert_eq!(g.active().is_some(), g.phase == Phase::Playing);
            since_round = if before.round == g.round {
                since_round + 1
            } else {
                0
            };
            assert!(since_round < 150, "stuck {seed}/{step}");
            if g.phase == Phase::Playing {
                let view = g.public();
                assert_eq!(view["bank"]["cards"], json!([g.bank[0], null]));
                let mut other = g.clone();
                other.bank[1] = if g.bank[1].rank == crate::Rank::Two {
                    "9s"
                } else {
                    "2s"
                }
                .parse()
                .expect("card");
                other.shoe = Deck::default();
                assert_eq!(view, other.public());
            }
        }
        assert!(g.round > 30);
    }
}
