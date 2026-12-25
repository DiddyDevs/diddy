//! The Games plugin that ships with Diddy (`assets/plugins`, built by `cargo xtask plugins`),
//! run in the real host by several clients that hear each other. Its rules are tested in
//! `diddy-games`; this checks the WIT glue, what goes to whom and how, and whole hands.
//!
//! The public state goes out at most every 900 ms. Instead of waiting for that, each step
//! puts the clients' clocks forward. No failure here prints a message or a page: they hold cards.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

mod common;

use common::builtin_dir;
use diddy_plugins::call_view::{CallView, UiAction, check_call_view};
use diddy_plugins::manager::{Dispatch, PluginManager};
use diddy_plugins::{
    Builtin, CallDevice, CallInfo, CallMessage, CallPeople, Effect, Limits, PageReport, Permission,
    PluginEvent,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const WASM: &[u8] = include_bytes!("../../../assets/plugins/games.wasm");
const MANIFEST: &[u8] = include_bytes!("../../../assets/plugins/games.json");
const ID: &str = "games";
const EVENT: &str = "app.diddy.games";
const NAMES: [&str; 3] = ["Alice", "Bob", "Carol"];
/// How far the clocks go in one step.
const STEP: Duration = Duration::from_millis(100);
const ALICE: usize = 0;
const BOB: usize = 1;
const CAROL: usize = 2;

fn device(i: usize) -> CallDevice {
    let name = NAMES[i].to_lowercase();
    CallDevice {
        user_id: format!("@{name}:x"),
        device_id: name.to_uppercase(),
    }
}

/// The call as client `i` sees it.
fn call(i: usize, present: &[usize]) -> CallInfo {
    CallInfo {
        room_id: "!r:x".into(),
        own_user_id: device(i).user_id,
        own_device_id: device(i).device_id,
        devices: present.iter().map(|&j| device(j)).collect(),
    }
}

/// What the app knows about the others: as in the app, the own device is in no list.
fn people(i: usize, reachable: &[usize]) -> CallPeople {
    CallPeople {
        names: (0..NAMES.len())
            .map(|j| (device(j).user_id, NAMES[j].to_owned()))
            .collect(),
        encrypted: reachable
            .iter()
            .filter(|&&j| j != i)
            .map(|&j| device(j))
            .collect(),
    }
}

struct Client {
    manager: PluginManager,
    /// What the page got last.
    page: Value,
    view: CallView,
    ticks: Option<u32>,
    in_call: bool,
    _dir: TempDir,
}

/// A message on its way, or delivered.
#[derive(Clone)]
struct Wire {
    from: usize,
    to: usize,
    content: String,
    encrypted: bool,
}

impl Wire {
    /// The record inside the envelope: its name and fields.
    fn message(&self) -> (String, Value) {
        let envelope: Value = serde_json::from_str(&self.content).expect("an envelope");
        let (kind, fields) = envelope["message"]
            .as_object()
            .and_then(|m| m.iter().next())
            .expect("a message");
        (kind.clone(), fields.clone())
    }
}

struct Call {
    clients: Vec<Client>,
    queue: VecDeque<Wire>,
    /// Everything that was sent.
    sent: Vec<Wire>,
    /// Senders whose messages are lost.
    mute: BTreeSet<usize>,
}

impl Call {
    fn new(count: usize) -> Self {
        let present: Vec<usize> = (0..count).collect();
        let clients = present
            .iter()
            .map(|&i| {
                let builtin = Builtin::new(MANIFEST, WASM).expect("the manifest is valid");
                let dir = builtin_dir(&builtin);
                let manager =
                    PluginManager::with_builtins(dir.path(), Limits::default(), vec![builtin]);
                manager.set_call_people(people(i, &present));
                Client {
                    manager,
                    page: Value::Null,
                    view: CallView::default(),
                    ticks: None,
                    in_call: true,
                    _dir: dir,
                }
            })
            .collect();
        let mut this = Self {
            clients,
            queue: VecDeque::new(),
            sent: Vec::new(),
            mute: BTreeSet::new(),
        };
        for &i in &present {
            let started = this.clients[i].manager.set_call(Some(call(i, &present)));
            this.perform(i, started);
        }
        this
    }

    /// Does what the plugin of client `i` asked for.
    fn perform(&mut self, i: usize, dispatch: Dispatch) {
        for (_, reply) in &dispatch.replies {
            assert_eq!(reply, &Ok(()), "client {i}: the plugin failed");
        }
        for action in dispatch.actions {
            let client = &mut self.clients[i];
            let (content, to, encrypted) = match action.effect {
                Effect::SendCallMessage {
                    event_type,
                    content,
                    to,
                } => {
                    assert_eq!(event_type, EVENT);
                    (content, to, false)
                }
                Effect::SendEncryptedCallMessage {
                    event_type,
                    content,
                    to,
                } => {
                    assert_eq!(event_type, EVENT);
                    (content, to, true)
                }
                Effect::PagePost(text) => {
                    client.page = serde_json::from_str(&text).expect("JSON for the page");
                    continue;
                }
                Effect::SetCallView(view) => {
                    assert_eq!(check_call_view(&view, &[]), Ok(()));
                    client.view = *view;
                    continue;
                }
                Effect::SetTicks(interval) => {
                    client.ticks = interval;
                    continue;
                }
                Effect::SetPage(html) => {
                    assert!(html.contains("diddy.js"));
                    continue;
                }
                other => panic!("an effect the plugin has no permission for: {other:?}"),
            };
            for device_to in to {
                let to = (0..NAMES.len())
                    .find(|&j| device(j) == device_to)
                    .expect("somebody of the call");
                assert_ne!(to, i, "nothing is sent to oneself");
                let wire = Wire {
                    from: i,
                    to,
                    content: content.clone(),
                    encrypted,
                };
                self.sent.push(wire.clone());
                self.queue.push_back(wire);
            }
        }
    }

    fn event(&mut self, i: usize, event: PluginEvent) {
        let dispatch = self.clients[i].manager.dispatch_to(ID, &event);
        self.perform(i, dispatch);
    }

    /// The page of client `i` sends a command.
    fn command(&mut self, i: usize, command: Value) {
        self.event(
            i,
            PluginEvent::Page(PageReport::Message(command.to_string())),
        );
    }

    fn press(&mut self, i: usize, id: &str) {
        self.event(
            i,
            PluginEvent::UiAction(UiAction {
                id: id.into(),
                value: None,
            }),
        );
    }

    /// Delivers what is on its way, lets the timers fire and a moment pass.
    fn step(&mut self) {
        for _ in 0..self.queue.len() {
            let Some(wire) = self.queue.pop_front() else {
                break;
            };
            if self.mute.contains(&wire.from) || !self.clients[wire.to].in_call {
                continue;
            }
            let dispatch = self.clients[wire.to]
                .manager
                .dispatch_event(&PluginEvent::CallMessage(CallMessage {
                    event_type: EVENT.into(),
                    sender: device(wire.from).user_id,
                    content: wire.content,
                }));
            self.perform(wire.to, dispatch);
        }
        for i in 0..self.clients.len() {
            if self.clients[i].ticks.is_some() {
                self.event(i, PluginEvent::Tick);
            }
        }
        for client in &self.clients {
            client.manager.advance_clock(STEP);
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..300 {
            if done(self) {
                return;
            }
            self.step();
        }
        assert!(done(self), "never: {what}");
    }

    fn page(&self, i: usize) -> &Value {
        &self.clients[i].page
    }

    fn table(&self, i: usize) -> &Value {
        &self.page(i)["table"]
    }

    fn seated(&self, i: usize) -> usize {
        self.table(i)["players"].as_array().map_or(0, Vec::len)
    }

    fn has_hand(&self, i: usize) -> bool {
        !self.page(i)["private"].is_null()
    }

    /// `host` opens a table of `kind`, the others see the invitation, `guests` join and the
    /// host starts.
    fn start_game(&mut self, host: usize, guests: &[usize], kind: &str) {
        self.command(host, json!({"do":"open","kind":kind,"options":{}}));
        assert_eq!(self.table(host)["kind"], kind);
        assert_eq!(self.seated(host), 1, "the host sits down at its own table");
        self.until("everybody sees the table", |c| {
            (0..c.clients.len()).all(|i| c.table(i)["kind"] == kind)
        });
        for i in (0..self.clients.len()).filter(|&i| i != host) {
            let toast = self.clients[i].view.toast.as_ref().expect("an invitation");
            assert!(toast.text.contains(NAMES[host]), "it names who opened");
            assert_eq!(self.page(i)["role"], "spectator");
            assert_eq!(self.page(i)["can_join"], true);
        }
        for &guest in guests {
            self.command(guest, json!({"do":"join"}));
        }
        self.until("the host seats the guests", |c| {
            c.seated(host) == 1 + guests.len() && c.page(host)["can_start"] == true
        });
        self.command(host, json!({"do":"start"}));
        let players: Vec<usize> = guests.iter().copied().chain([host]).collect();
        self.until("every player has a hand", |c| {
            players.iter().all(|&i| c.has_hand(i))
        });
    }

    /// Every hand went encrypted to the device of the player it belongs to, and every move of
    /// a player went encrypted too.
    fn assert_hidden_things_went_encrypted(&self, host: usize) {
        let mut hands = 0;
        for wire in &self.sent {
            let (kind, fields) = wire.message();
            match kind.as_str() {
                "hand" => {
                    hands += 1;
                    assert!(wire.encrypted, "a hand in the clear");
                    assert_eq!(wire.from, host);
                    let seat = self.table(host)["players"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|p| p["id"] == fields["player"]);
                    if let Some(seat) = seat {
                        assert_eq!(seat["user_id"], device(wire.to).user_id);
                    }
                }
                "play" if !fields["command"]["act"].is_null() => {
                    assert!(wire.encrypted, "a move in the clear");
                    assert_eq!(wire.to, host);
                }
                _ => assert!(!wire.encrypted),
            }
        }
        assert!(hands > 0);
    }
}

/// The cards of a private view, as they would read in a message.
fn cards(private: &Value) -> Vec<String> {
    let field = if private["hand"].is_array() {
        &private["hand"]
    } else {
        &private["cards"]
    };
    vec![field.to_string()]
}

#[test]
fn the_plugin_ships_enabled_with_its_permissions() {
    let builtin = Builtin::new(MANIFEST, WASM).expect("the manifest is valid");
    let dir = builtin_dir(&builtin);
    let manager = PluginManager::with_builtins(dir.path(), Limits::default(), vec![builtin]);
    let summaries = manager.summaries();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].built_in && summaries[0].enabled);
    assert_eq!(summaries[0].name, "Games");
    assert_eq!(summaries[0].call_events, [EVENT]);
    assert_eq!(
        summaries[0].permissions,
        [Permission::Call, Permission::Page]
    );
    assert!(summaries[0].hosts.is_empty() && summaries[0].frame_hosts.is_empty());
    assert!(manager.uninstall(ID).is_err());
}

#[test]
fn a_hand_of_poker_then_the_host_leaves_and_the_call_ends() {
    let mut c = Call::new(3);
    for i in [ALICE, BOB, CAROL] {
        assert_eq!(c.clients[i].ticks, Some(200));
        let button = c.clients[i].view.button.as_ref().expect("a button");
        assert_eq!(button.icon, "dice");
        assert!(c.table(i).is_null());
    }
    c.press(ALICE, "show");
    let panel = c.clients[ALICE].view.panel.as_ref().expect("the panel");
    assert!(panel.page.is_some());
    c.event(
        ALICE,
        PluginEvent::Page(PageReport::Connected("http://127.0.0.1:9".into())),
    );
    assert_eq!(c.page(ALICE)["own"]["user_id"], device(ALICE).user_id);

    c.start_game(ALICE, &[BOB], "poker");
    assert_eq!(c.page(BOB)["names"][device(ALICE).user_id], "Alice");
    assert!(!c.has_hand(CAROL), "a spectator");
    let secret: Vec<String> = [ALICE, BOB]
        .iter()
        .flat_map(|&i| cards(&c.page(i)["private"]))
        .collect();

    // Everybody calls or checks until the hand is over.
    let mut moved = BTreeSet::new();
    let mut steps = 0;
    let mut before_showdown = 0;
    while c.table(ALICE)["public"]["state"] != "over" {
        steps += 1;
        assert!(steps <= 600, "the hand hangs");
        before_showdown = c.sent.len();
        for i in [ALICE, BOB] {
            let public = &c.table(i)["public"];
            let to_act = &public["to_act"];
            let turn = public["turn"].as_u64().unwrap_or_default();
            if to_act["player"] == c.page(i)["player"] && moved.insert(turn) {
                let kind = if to_act["to_call"] == 0 {
                    "check"
                } else {
                    "call"
                };
                c.command(i, json!({"do":"act","action":{"do":kind,"turn":turn}}));
                assert!(c.page(i)["refusal"].is_null());
            }
        }
        c.step();
    }
    c.until("everybody sees the result", |c| {
        [BOB, CAROL]
            .iter()
            .all(|&i| c.table(i)["public"]["state"] == "over")
    });
    for i in [ALICE, BOB, CAROL] {
        let public = &c.table(i)["public"];
        assert_eq!(public["board"].as_array().map(Vec::len), Some(5));
        // The winner is shown; a beaten hand may be thrown away unseen.
        let shown = public["result"]["shown"].as_array();
        assert!(shown.is_some_and(|s| !s.is_empty()), "no showdown");
    }
    for wire in c.sent[..before_showdown].iter().filter(|w| !w.encrypted) {
        assert!(
            !secret.iter().any(|cards| wire.content.contains(cards)),
            "hole cards in the clear before the showdown"
        );
    }
    assert!(
        c.sent.iter().all(|w| !(w.encrypted && w.to == CAROL)),
        "nothing private for a spectator"
    );
    c.assert_hidden_things_went_encrypted(ALICE);

    // The host leaves the call: the table closes for the others.
    c.clients[ALICE].in_call = false;
    let ended = c.clients[ALICE].manager.set_call(None);
    c.perform(ALICE, ended);
    assert_eq!(c.clients[ALICE].ticks, None);
    assert!(c.page(ALICE).is_null());
    assert_eq!(c.clients[ALICE].view, CallView::default());
    for i in [BOB, CAROL] {
        c.clients[i]
            .manager
            .set_call_people(people(i, &[BOB, CAROL]));
        let left = c.clients[i].manager.set_call(Some(call(i, &[BOB, CAROL])));
        c.perform(i, left);
        assert_eq!(c.table(i)["phase"], "closed");
        assert!(!c.has_hand(i));
        assert_eq!(c.page(i)["names"][device(ALICE).user_id], "Alice");
    }
    // The call ends for Bob.
    let ended = c.clients[BOB].manager.set_call(None);
    c.perform(BOB, ended);
    assert_eq!(c.clients[BOB].ticks, None);
    assert!(c.page(BOB).is_null());
    assert_eq!(c.clients[BOB].view, CallView::default());
}

/// How many cards of the colour `letter` stands for are in `hand`.
fn held(hand: &Value, letter: char) -> usize {
    hand.as_array()
        .into_iter()
        .flatten()
        .filter(|card| card.as_str().is_some_and(|c| c.starts_with(letter)))
        .count()
}

/// Which of the cards that go the host plays, so that a round of Last Card is soon over:
/// skips, reverses and draw cards first (with two players they give another turn), wild cards
/// last, else the colour held most.
fn best_card(private: &Value) -> Option<&str> {
    private["playable"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .max_by_key(|card| {
            let wild = card.starts_with('w');
            let another_turn = !wild && card.ends_with(['s', 'r', 'd']);
            let colour = card.chars().next().unwrap_or_default();
            (!wild, another_turn, held(&private["hand"], colour))
        })
}

/// What Bob plays: a number of a colour the host holds, so that the host can go on, else
/// nothing. A round of chance alone can take minutes.
fn helpful_card<'a>(private: &'a Value, hosts: &Value) -> Option<&'a str> {
    private["playable"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .filter(|card| card.ends_with(|c: char| c.is_ascii_digit()) && !card.starts_with('w'))
        .max_by_key(|card| held(hosts, card.chars().next().unwrap_or_default()))
}

fn most_held_colour(hand: &Value) -> &'static str {
    [
        ('c', "coral"),
        ('a', "amber"),
        ('t', "teal"),
        ('v', "violet"),
    ]
    .into_iter()
    .max_by_key(|(letter, _)| held(hand, *letter))
    .map_or("coral", |(_, colour)| colour)
}

#[test]
fn a_round_of_last_card() {
    let mut c = Call::new(3);
    c.start_game(ALICE, &[BOB], "last_card");
    let secret: Vec<String> = [ALICE, BOB]
        .iter()
        .flat_map(|&i| cards(&c.page(i)["private"]))
        .collect();
    // Bob plays into the host's hand.
    let mut acted = BTreeSet::new();
    let mut moves = [0; 2];
    let mut steps = 0;
    while c.table(ALICE)["public"]["phase"] != "over" {
        steps += 1;
        assert!(steps <= 2400, "the round hangs");
        for i in [ALICE, BOB] {
            let public = &c.table(i)["public"];
            let private = &c.page(i)["private"];
            let turn = public["turn"].as_u64().unwrap_or_default();
            let seq = public["last"]["seq"].as_u64().unwrap_or_default();
            if public["current"] != c.page(i)["player"]
                || private.is_null()
                || !acted.insert((i, turn, seq))
            {
                continue;
            }
            let card = if i == ALICE {
                best_card(private)
            } else {
                helpful_card(private, &c.page(ALICE)["private"]["hand"])
            };
            let action = if let Some(card) = card {
                let mut play = json!({"do":"play","turn":turn,"card":card,"call":true});
                if card.starts_with('w') {
                    play["colour"] = json!(most_held_colour(&private["hand"]));
                }
                play
            } else if public["drawn"] == true {
                json!({"do":"pass","turn":turn})
            } else {
                json!({"do":"draw","turn":turn})
            };
            c.command(i, json!({"do":"act","action":action}));
            moves[i] += 1;
        }
        c.step();
    }
    assert!(moves.iter().all(|&n| n > 0), "both moved");
    c.until("everybody sees who won", |c| {
        [BOB, CAROL]
            .iter()
            .all(|&i| c.table(i)["public"]["result"] == c.table(ALICE)["public"]["result"])
    });
    assert!(!c.table(ALICE)["public"]["result"]["winner"].is_null());
    assert!(!c.has_hand(CAROL));
    assert!(c.sent.iter().all(|w| !(w.encrypted && w.to == CAROL)));
    for wire in c.sent.iter().filter(|w| !w.encrypted) {
        assert!(
            !secret.iter().any(|cards| wire.content.contains(cards)),
            "a dealt hand in the clear"
        );
    }
    c.assert_hidden_things_went_encrypted(ALICE);
}

#[test]
fn a_hand_the_host_cannot_encrypt_waits_and_never_goes_in_the_clear() {
    let mut c = Call::new(2);
    c.command(ALICE, json!({"do":"open","kind":"poker","options":{}}));
    c.until("Bob sees the table", |c| c.table(BOB)["kind"] == "poker");
    c.command(BOB, json!({"do":"join"}));
    c.until("Bob is seated", |c| c.seated(ALICE) == 2);
    // From here on nothing Bob says arrives, so that he cannot ask for his hand again.
    c.until("Bob has nothing more to say", |c| c.queue.is_empty());
    c.mute.insert(BOB);
    // Bob's keys go without the plugin hearing of it yet: the host refuses the send.
    c.clients[ALICE]
        .manager
        .set_call_people(people(ALICE, &[ALICE]));
    c.command(ALICE, json!({"do":"start"}));
    // Three seconds: the host tries again every second.
    for _ in 0..30 {
        c.step();
    }
    assert_eq!(c.table(BOB)["phase"], "running");
    assert!(!c.has_hand(BOB));
    assert!(
        c.sent.iter().all(|w| w.message().0 != "hand"),
        "a hand went out without keys"
    );
    // The keys are back.
    c.clients[ALICE]
        .manager
        .set_call_people(people(ALICE, &[ALICE, BOB]));
    let told = c.clients[ALICE].manager.call_people_changed();
    c.perform(ALICE, told);
    c.until("Bob gets his hand", |c| c.has_hand(BOB));
    c.assert_hidden_things_went_encrypted(ALICE);
}

#[test]
fn without_keys_a_guest_can_only_watch() {
    let mut c = Call::new(2);
    for i in [ALICE, BOB] {
        c.clients[i].manager.set_call_people(people(i, &[i]));
        let told = c.clients[i].manager.call_people_changed();
        c.perform(i, told);
    }
    c.command(ALICE, json!({"do":"open","kind":"last_card","options":{}}));
    assert_eq!(c.seated(ALICE), 1);
    c.until("Bob sees the table", |c| {
        c.table(BOB)["kind"] == "last_card"
    });
    assert_eq!(c.page(BOB)["can_join"], false);
    assert_eq!(c.page(BOB)["join_refusal"], "encryption_required");
}

#[test]
fn a_plugin_switched_off_in_between_catches_up() {
    let mut c = Call::new(2);
    c.start_game(ALICE, &[BOB], "last_card");
    let hand = c.page(BOB)["private"]["hand"].clone();

    c.clients[BOB].manager.set_enabled(ID, false).expect("off");
    c.clients[BOB].ticks = None;
    c.clients[BOB].page = Value::Null;
    let off = c.clients[BOB].manager.dispatch_to(ID, &PluginEvent::Tick);
    assert!(off.replies.is_empty() && off.actions.is_empty());
    for _ in 0..5 {
        c.step();
    }

    c.clients[BOB].manager.set_enabled(ID, true).expect("on");
    let told = c.clients[BOB].manager.sync_call();
    c.perform(BOB, told);
    assert_eq!(c.clients[BOB].ticks, Some(200));
    c.until("Bob is back at the table with his hand", |c| {
        c.has_hand(BOB)
    });
    assert_eq!(c.page(BOB)["role"], "player");
    assert_eq!(c.page(BOB)["private"]["hand"], hand);
    c.assert_hidden_things_went_encrypted(ALICE);
}

#[test]
fn the_call_view_and_the_page_follow_the_interface_language() {
    let mut c = Call::new(2);
    c.press(ALICE, "show");
    let labels = |c: &Call| {
        let view = &c.clients[ALICE].view;
        let button = view.button.as_ref().expect("a button");
        let panel = view.panel.as_ref().expect("a panel");
        (
            button.label.clone(),
            panel.title.clone(),
            panel.browser_button.clone(),
        )
    };
    let owned = |texts: [&str; 3]| {
        let [a, b, c] = texts.map(str::to_owned);
        (a, b, c)
    };
    assert_eq!(labels(&c), owned(["Games", "Games", "Open games"]));
    assert_eq!(c.page(ALICE)["language"], "en");

    diddy_i18n::select("de");
    let told = c.clients[ALICE].manager.language_changed();
    c.perform(ALICE, told);
    let german = labels(&c);
    let language = c.page(ALICE)["language"].clone();
    diddy_i18n::select("en");
    assert_eq!(german, owned(["Spiele", "Spiele", "Spiele öffnen"]));
    assert_eq!(language, "de");

    let told = c.clients[ALICE].manager.language_changed();
    c.perform(ALICE, told);
    assert_eq!(labels(&c), owned(["Games", "Games", "Open games"]));
}

/// The names the plugin passes on are the host's, for whoever is in the call.
#[test]
fn people_are_shown_by_name() {
    let mut c = Call::new(2);
    c.command(ALICE, json!({"do":"open","kind":"poker","options":{}}));
    c.until("Bob sees the table", |c| c.table(BOB)["kind"] == "poker");
    let toast = c.clients[BOB].view.toast.as_ref().expect("an invitation");
    assert!(toast.text.starts_with("Alice "));
    let names: BTreeMap<String, String> =
        serde_json::from_value(c.page(BOB)["names"].clone()).expect("names");
    assert_eq!(
        names,
        BTreeMap::from([0, 1].map(|i| (device(i).user_id, NAMES[i].to_owned())))
    );
    // A name that changes arrives with the next `call-devices`.
    let mut renamed = people(BOB, &[ALICE, BOB]);
    renamed
        .names
        .insert(device(ALICE).user_id, "Alicia".to_owned());
    c.clients[BOB].manager.set_call_people(renamed);
    let told = c.clients[BOB].manager.call_people_changed();
    c.perform(BOB, told);
    assert_eq!(c.page(BOB)["names"][device(ALICE).user_id], "Alicia");
}
