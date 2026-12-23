use super::*;
use crate::Game;
use crate::protocol::Gone;
use serde_json::json;

struct Counter(u32);

impl Game for Counter {
    fn act(&mut self, _: PlayerId, _: &Value, _: &mut Ctx<'_>) -> Result<(), Refusal> {
        self.0 += 1;
        Ok(())
    }
    fn join(&mut self, _: PlayerId, _: &mut Ctx<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn leave(&mut self, _: PlayerId, _: &mut Ctx<'_>) {}
    fn tick(&mut self, _: &mut Ctx<'_>) -> bool {
        false
    }
    fn public(&self) -> Value {
        json!(self.0)
    }
    fn private(&self, p: PlayerId) -> Option<Value> {
        Some(json!({"secret":p,"round":self.0}))
    }
}

pub(super) fn counter(
    _: GameKind,
    _: &Value,
    _: &[PlayerId],
    _: &mut Ctx<'_>,
) -> Result<Box<dyn Game>, Refusal> {
    Ok(Box::new(Counter(0)))
}

pub(super) fn device(i: usize) -> CallDevice {
    CallDevice {
        user_id: format!("@{i}:x"),
        device_id: format!("d{i}"),
    }
}
fn engine(i: usize, n: usize) -> Engine {
    let devices: Vec<_> = (0..n).map(device).collect();
    let mut e = Engine::new("!r:x".into(), device(i), devices.clone(), counter);
    e.set_encrypted(others(devices, i));
    e
}

/// What the host's `encrypted-devices` answers for client `i`: never its own device.
pub(super) fn others(mut devices: Vec<CallDevice>, i: usize) -> Vec<CallDevice> {
    devices.retain(|d| *d != device(i));
    devices
}

fn command(e: &mut Engine, cmd: Command, now: u64) -> Option<Send> {
    e.command(
        cmd,
        &mut Ctx {
            now,
            pick: &mut |_| 0,
        },
        &mut Budget::default(),
    )
}

fn open(e: &mut Engine, kind: GameKind) {
    command(
        e,
        Command::Open {
            kind,
            options: json!({}),
        },
        1,
    );
}

fn state(e: &Engine) -> &State {
    e.state().expect("table")
}

fn play(e: &mut Engine, d: CallDevice, n: u64, command: Play) {
    let content = Message::Play {
        id: state(e).id.clone(),
        from: d.clone(),
        number: n,
        command,
    }
    .encode("!r:x")
    .expect("play");
    e.receive(
        &d.user_id,
        &content,
        &mut Ctx {
            now: n,
            pick: &mut |_| 0,
        },
    );
}

#[test]
fn one_seat_per_user_even_when_their_second_device_is_in_the_call() {
    let mut e = engine(0, 3);
    let mut other = device(1);
    other.device_id = "phone".into();
    e.devices.push(other.clone());
    open(&mut e, GameKind::Blackjack);
    play(&mut e, device(1), 1, Play::Join);
    play(&mut e, other.clone(), 1, Play::Join);
    assert_eq!(e.delivery.refusals[0].1.code, Refusal::AlreadySeated);
    assert_eq!(state(&e).players.len(), 2);
    command(&mut e, Command::Start {}, 5);
    let id = PlayerId(2);
    play(&mut e, other.clone(), 2, Play::Leave { player: id });
    assert_eq!(e.delivery.refusals[0].1.code, Refusal::NotSeated);
    play(&mut e, device(1), 2, Play::Leave { player: id });
    play(&mut e, device(1), 1, Play::Join);
    assert_eq!(state(&e).players.len(), 1);
    play(&mut e, other.clone(), 3, Play::Join);
    assert_eq!(state(&e).seat(&other).map(|p| p.id), Some(id));
    play(
        &mut e,
        device(2),
        5,
        Play::Act {
            player: id,
            action: json!({}),
        },
    );
    assert_eq!(state(&e).public, 0);
}

#[test]
fn host_refuses_an_unreachable_device_and_player_matches_the_number() {
    let mut host = engine(0, 3);
    let mut guest = engine(1, 3);
    host.set_encrypted(vec![device(0)]);
    open(&mut host, GameKind::LastCard);
    command(&mut host, Command::Start {}, 2);
    assert_eq!(host.refusal().expect("too few").code, Refusal::PlayerCount);
    let mut ctx = Ctx {
        now: 100,
        pick: &mut |_| 0,
    };
    let mut budget = Budget::default();
    let Some(Send::Ordinary { content, .. }) = host.flush(2, &mut budget).pop() else {
        panic!("invitation")
    };
    guest.receive(&device(2).user_id, &content, &mut ctx);
    assert!(guest.state().is_none());
    guest.receive(&device(0).user_id, &content, &mut ctx);
    let Some(Send::Ordinary { content, .. }) = command(&mut guest, Command::Join {}, 101) else {
        panic!("join")
    };
    host.receive(&device(2).user_id, &content, &mut ctx);
    assert!(host.delivery.refusals.is_empty());
    host.receive(&device(1).user_id, &content, &mut ctx);
    let Some(Send::Ordinary { content, to }) = host.flush(103, &mut budget).pop() else {
        panic!("answer")
    };
    assert_eq!(to, [device(1)]);
    guest.receive(&device(0).user_id, &content, &mut ctx);
    let refusal = guest.refusal().expect("refused");
    assert_eq!(
        (refusal.number, refusal.code),
        (101, Refusal::EncryptionRequired)
    );
    command(&mut guest, Command::Join {}, 102);
    guest.receive(&device(0).user_id, &content, &mut ctx);
    assert!(guest.refusal().is_none());
    assert_eq!(state(&host).players.len(), 1);
}

#[test]
fn only_changed_hands_go_out_and_actions_with_hidden_cards_are_encrypted() {
    let mut host = engine(0, 3);
    let mut guest = engine(1, 3);
    open(&mut host, GameKind::Poker);
    play(&mut host, device(1), 1, Play::Join);
    command(&mut host, Command::Start {}, 2);
    let mut budget = Budget::default();
    let messages = host.flush(100, &mut budget);
    assert_eq!(messages.len(), 2);
    let mut ctx = Ctx {
        now: 120,
        pick: &mut |_| 0,
    };
    for send in messages {
        match send {
            Send::Ordinary { content, .. } => guest.receive(&device(0).user_id, &content, &mut ctx),
            Send::Encrypted { content, to } => {
                assert_eq!(to, device(1));
                guest.receive(&device(2).user_id, &content, &mut ctx);
                assert!(guest.private().is_none());
                guest.receive(&device(0).user_id, &content, &mut ctx);
            }
        }
    }
    assert!(guest.private().is_some());
    let action = || Command::Act {
        action: json!({"do":"play"}),
    };
    assert!(
        matches!(command(&mut guest,action(),121),Some(Send::Encrypted{to,..}) if to==device(0))
    );
    guest.set_encrypted(vec![]);
    assert!(command(&mut guest, action(), 122).is_none());
    assert_eq!(
        guest.refusal().expect("no keys").code,
        Refusal::EncryptionRequired
    );
    play(&mut host, device(2), 1, Play::Join);
    let updates = host.flush(1200, &mut budget);
    assert_eq!(updates.len(), 2);
    assert!(matches!(&updates[1],Send::Encrypted{to,..} if *to==device(2)));
    let restate = host.flush(20_000, &mut budget);
    assert!(matches!(restate.as_slice(), [Send::Ordinary { .. }]));
    command(&mut host, Command::Close {}, 20_001);
    let final_state = state(&host).clone();
    assert!(host.private().is_none());
    assert_eq!(final_state.public, 0);
    assert!(host.flush(20_001, &mut budget).is_empty());
    assert_eq!(host.flush(21_000, &mut budget).len(), 1);
    command(
        &mut host,
        Command::Open {
            kind: GameKind::Roulette,
            options: json!({}),
        },
        1,
    );
    assert!(state(&host).id > final_state.id);
}

#[test]
fn ten_fast_players_fit_every_sliding_window_and_receive_the_final_revision() {
    let mut host = engine(0, 10);
    open(&mut host, GameKind::Roulette);
    for i in 1..10 {
        play(&mut host, device(i), 1, Play::Join);
    }
    command(&mut host, Command::Start {}, 5);
    let mut budget = Budget::default();
    let mut window = VecDeque::new();
    let mut hands = BTreeMap::new();
    let mut public = 0;
    for now in (100..=45_000).step_by(100) {
        if now <= 30_000 {
            command(&mut host, Command::Act { action: json!({}) }, now);
            play(&mut host, device(1), now, Play::Join);
        }
        for send in host.flush(now, &mut budget) {
            window.retain(|at| now - *at < 10_000);
            window.push_back(now);
            assert!(window.len() <= 36);
            match send {
                Send::Ordinary { content, .. } => {
                    assert!(!content.contains("secret"));
                    if let Some(Message::State { table, .. }) = Message::parse("!r:x", &content) {
                        public = table.seq;
                    }
                }
                Send::Encrypted { content, to } => {
                    let Some(Message::Hand { seq, player, .. }) = Message::parse("!r:x", &content)
                    else {
                        panic!("hand")
                    };
                    assert_eq!(state(&host).seat(&to).map(|p| p.id), Some(player));
                    hands.insert(player, seq);
                }
            }
        }
    }
    assert_eq!(public, state(&host).seq);
    assert_eq!(hands.len(), 9);
    assert!(hands.values().all(|seq| *seq == public));
}

#[test]
fn strict_records_sizes_and_depth() {
    let mut host = engine(0, 2);
    open(&mut host, GameKind::Poker);
    let Some(Send::Ordinary { content, .. }) = host.flush(1, &mut Budget::default()).pop() else {
        panic!("state")
    };
    assert!(Message::parse("!other:x", &content).is_none());
    assert!(Message::parse("!r:x", &format!("{content}{}", " ".repeat(16384))).is_none());
    let wire: Value = serde_json::from_str(&content).expect("json");
    for (field, bad) in [
        ("seq", json!(0)),
        ("seq", json!(u64::MAX)),
        ("phase", json!("done")),
        ("extra", json!(true)),
        ("options", json!({"long":"x".repeat(2048)})),
    ] {
        let mut m = wire.clone();
        m["message"]["state"]["table"][field] = bad;
        assert!(Message::parse("!r:x", &m.to_string()).is_none());
    }
    let mut m = wire;
    let players = &mut m["message"]["state"]["table"]["players"];
    *players = json!([players[0], players[0]]);
    assert!(Message::parse("!r:x", &m.to_string()).is_none());
    assert!(crate::protocol::decode::<Value>(&"[".repeat(16_384)).is_none());
    assert!(crate::protocol::decode::<Command>(r#"{"do":"start","force":true}"#).is_none());
}

#[test]
fn discovery_waits_for_a_peer_and_a_gap_requests_the_current_state() {
    let mut guest = engine(0, 1);
    let mut budget = Budget::default();
    assert!(guest.flush(1, &mut budget).is_empty());
    let mut ctx = Ctx {
        now: 100,
        pick: &mut |_| 0,
    };
    guest.participants(vec![device(0), device(1)], &mut ctx);
    let Some(Send::Ordinary { content, to }) = guest.flush(100, &mut budget).pop() else {
        panic!("request")
    };
    assert_eq!(to, [device(1)]);
    assert!(matches!(
        Message::parse("!r:x", &content),
        Some(Message::Request { missing: None, .. })
    ));
    assert!(guest.flush(101, &mut budget).is_empty());
    let mut host = engine(1, 2);
    open(&mut host, GameKind::Blackjack);
    let mut host_budget = Budget::default();
    let Some(Send::Ordinary { content, .. }) = host.flush(100, &mut host_budget).pop() else {
        panic!("first state")
    };
    guest.receive(&device(1).user_id, &content, &mut ctx);
    command(&mut host, Command::Start {}, 500);
    let _lost = host.flush(1_000, &mut host_budget);
    command(&mut host, Command::Act { action: json!({}) }, 1_200);
    let Some(Send::Ordinary { content, .. }) = host.flush(2_000, &mut host_budget).pop() else {
        panic!("next state")
    };
    ctx.now = 2_000;
    guest.receive(&device(1).user_id, &content, &mut ctx);
    assert_eq!(state(&guest).public, 1);
    let Some(Send::Ordinary { content, to }) = guest.flush(2_000, &mut budget).pop() else {
        panic!("gap")
    };
    assert_eq!(to, [device(1)]);
    host.receive(&device(0).user_id, &content, &mut ctx);
    assert!(host.flush(2_100, &mut host_budget).is_empty());
    assert_eq!(host.flush(3_000, &mut host_budget).len(), 1);
    host.participants(vec![device(0)], &mut ctx);
    assert_eq!(state(&host).phase, Phase::Closed);
}

fn announce(e: &mut Engine, now: u64) -> Option<String> {
    let sends = e.flush(now, &mut Budget::default());
    sends.into_iter().find_map(|send| match send {
        Send::Ordinary { content, .. } => Some(content),
        Send::Encrypted { .. } => None,
    })
}

/// A host whose plugin was switched off or crashed says nothing and stays in the call.
#[test]
fn a_silent_hosts_table_closes_and_runs_again_when_they_are_back() {
    let (mut host, mut guest) = (engine(0, 2), engine(1, 2));
    open(&mut host, GameKind::Blackjack);
    command(&mut host, Command::Start {}, 10);
    let hear = |guest: &mut Engine, content: &str, now| {
        let mut ctx = Ctx {
            now,
            pick: &mut |_| 0,
        };
        guest.receive(&device(0).user_id, content, &mut ctx);
    };
    let first = announce(&mut host, 1_000).expect("state");
    hear(&mut guest, &first, 1_000);
    // Nothing changes at the table, but the host says that it is there.
    let again = announce(&mut host, 1_000 + RESTATE_MS).expect("state");
    hear(&mut guest, &again, 1_000 + RESTATE_MS);
    guest.flush(1_000 + SILENT_MS, &mut Budget::default());
    assert_eq!(state(&guest).phase, Phase::Running);
    let late = 1_000 + RESTATE_MS + SILENT_MS;
    guest.flush(late - 1, &mut Budget::default());
    assert_eq!(state(&guest).phase, Phase::Running);
    guest.flush(late, &mut Budget::default());
    assert_eq!(state(&guest).phase, Phase::Closed);
    // Only the network was away: the same revision brings the table back.
    let back = announce(&mut host, late).expect("state");
    hear(&mut guest, &back, late);
    assert_eq!(state(&guest).phase, Phase::Running);
    guest.flush(late + SILENT_MS, &mut Budget::default());
    assert_eq!(state(&guest).phase, Phase::Closed);
    // And whoever does not want to wait opens another table.
    open(&mut guest, GameKind::Roulette);
    assert!(guest.hosting());
    // A table its host closed stays closed.
    let (mut host, mut guest) = (engine(0, 2), engine(1, 2));
    open(&mut host, GameKind::Blackjack);
    let open = announce(&mut host, 1_000).expect("state");
    command(&mut host, Command::Close {}, 2_000);
    let closed = announce(&mut host, 2_000).expect("state");
    hear(&mut guest, &closed, 2_000);
    guest.flush(2_000 + SILENT_MS, &mut Budget::default());
    hear(&mut guest, &open, 2_000 + SILENT_MS);
    assert_eq!(state(&guest).phase, Phase::Closed);
}

/// A clock minutes behind must not hide the table without a word.
#[test]
fn clocks_may_be_minutes_apart_but_not_hours() {
    let seen = |behind: u64| {
        let now = 1_700_000_000_000;
        let (mut host, mut guest) = (engine(0, 2), engine(1, 2));
        command(
            &mut host,
            Command::Open {
                kind: GameKind::Roulette,
                options: json!({}),
            },
            now,
        );
        let content = announce(&mut host, now).expect("state");
        let mut ctx = Ctx {
            now: now - behind,
            pick: &mut |_| 0,
        };
        guest.receive(&device(0).user_id, &content, &mut ctx);
        guest.state().map(|_| guest.offset_ms())
    };
    assert_eq!(seen(0), Some(0));
    assert_eq!(seen(300_000), Some(300_000));
    assert_eq!(seen(3_600_000), None);
}

#[test]
fn whoever_left_is_still_known_until_they_are_back() {
    let mut host = engine(0, 2);
    open(&mut host, GameKind::Blackjack);
    play(&mut host, device(1), 10, Play::Join);
    let id = state(&host).seat(&device(1)).expect("seat").id;
    assert!(state(&host).left.is_empty());
    play(&mut host, device(1), 11, Play::Leave { player: id });
    let gone = Gone {
        id,
        user_id: device(1).user_id,
    };
    assert_eq!(state(&host).left, [gone]);
    play(&mut host, device(1), 12, Play::Join);
    assert!(state(&host).left.is_empty());
    assert_eq!(state(&host).seat(&device(1)).expect("seat").id, id);
}

/// `encrypted-devices` never lists the own device, so the engine must not ask it to.
#[test]
fn the_host_sits_down_without_its_own_device_being_listed() {
    let mut host = engine(0, 2);
    assert!(!host.encrypted.contains(&device(0)));
    open(&mut host, GameKind::Poker);
    assert_eq!(state(&host).players.len(), 1);
    assert_eq!(host.join_refusal(), Some(Refusal::AlreadySeated));
    command(&mut host, Command::Leave {}, 2);
    assert_eq!(host.join_refusal(), None);
    command(&mut host, Command::Join {}, 3);
    assert!(host.refusal().is_none());
    assert_eq!(state(&host).players.len(), 1);
    // Nobody else having keys changes nothing about the own seat.
    host.set_encrypted(vec![]);
    command(&mut host, Command::Leave {}, 4);
    command(&mut host, Command::Join {}, 5);
    assert_eq!(state(&host).players.len(), 1);
}

fn hand_to(sends: &[Send], to: &CallDevice) -> bool {
    sends
        .iter()
        .any(|send| matches!(send, Send::Encrypted { to: d, .. } if d == to))
}

#[test]
fn a_refused_hand_goes_again_and_never_in_the_clear() {
    let mut host = engine(0, 3);
    open(&mut host, GameKind::Poker);
    play(&mut host, device(1), 1, Play::Join);
    play(&mut host, device(2), 1, Play::Join);
    command(&mut host, Command::Start {}, 2);
    let mut budget = Budget::default();
    let sends = host.flush(1_000, &mut budget);
    assert!(hand_to(&sends, &device(1)) && hand_to(&sends, &device(2)));
    for send in &sends {
        if hand_to(std::slice::from_ref(send), &device(1)) {
            host.unsent(send, 1_000);
        }
    }
    // Held for a moment, so that a lasting refusal does not use up the budget.
    assert!(host.flush(1_200, &mut budget).is_empty());
    let again = host.flush(2_000, &mut budget);
    assert!(matches!(again.as_slice(), [Send::Encrypted { to, .. }] if *to == device(1)));
    // Keys gone: nothing for them, in no form, until they are back, then at once.
    host.unsent(&again[0], 2_000);
    host.set_encrypted(vec![device(2)]);
    assert!(host.flush(4_000, &mut budget).is_empty());
    host.unsent(&sends[sends.len() - 1], 4_000);
    host.set_encrypted(vec![device(1), device(2)]);
    let back = host.flush(4_001, &mut budget);
    assert!(hand_to(&back, &device(1)));
    assert!(back.iter().all(|s| matches!(s, Send::Encrypted { .. })));
}

#[test]
fn a_refused_state_request_and_command_are_not_forgotten() {
    let mut host = engine(0, 2);
    open(&mut host, GameKind::Blackjack);
    let mut budget = Budget::default();
    let state_message = host.flush(1_000, &mut budget);
    host.unsent(&state_message[0], 1_000);
    assert!(host.flush(1_500, &mut budget).is_empty());
    let again = host.flush(2_000, &mut budget);
    assert!(matches!(again.as_slice(), [Send::Ordinary { .. }]));

    let mut guest = engine(1, 2);
    let mut guest_budget = Budget::default();
    let request = guest.flush(1_000, &mut guest_budget);
    guest.unsent(&request[0], 1_000);
    assert!(guest.flush(1_100, &mut guest_budget).is_empty());
    assert_eq!(guest.flush(5_000, &mut guest_budget).len(), 1);

    let Send::Ordinary { content, .. } = &again[0] else {
        panic!("state")
    };
    guest.receive(
        &device(0).user_id,
        content,
        &mut Ctx {
            now: 2_000,
            pick: &mut |_| 0,
        },
    );
    let join = command(&mut guest, Command::Join {}, 2_100).expect("join");
    guest.unsent(&join, 2_100);
    let refusal = guest.refusal().expect("told");
    assert_eq!((refusal.number, refusal.code), (2_100, Refusal::NotAllowed));
    // A later command is not blamed for an earlier one.
    command(&mut guest, Command::Join {}, 2_200);
    guest.unsent(&join, 2_200);
    assert!(guest.refusal().is_none());
}
