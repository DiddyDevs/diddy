use serde_json::{Value, json};

use super::spec::{make_key, membership};
use super::*;
use crate::names;
use crate::port::{Origin, RoomEvent, Token, Transport};

const US: &str = "@ava:example.org";
const BEN: &str = "@ben:example.org";
const URL: &str = "wss://media.example.org";

/// A session with its open requests.
struct Table {
    call: Session,
    asks: Vec<(RequestId, Request)>,
    out: Vec<Output>,
    now: Now,
}

fn encrypted(events: Vec<RoomEvent>) -> CallRoom {
    CallRoom {
        encrypted: true,
        events,
        joined: None,
    }
}

impl Table {
    fn sit(format: Format, kind: CallKind, announce: bool, room: CallRoom) -> Self {
        let now = Now {
            running: Duration::ZERO,
            wall_ms: 1_000_000,
        };
        let config = Config {
            format,
            kind,
            announce,
            intent: Intent::Audio,
            room_id: "!room".to_owned(),
            us: DeviceAddress {
                user_id: US.to_owned(),
                device_id: "AVA".to_owned(),
            },
            other: Some(BEN.to_owned()),
            random: [7; 16],
            make_key,
        };
        let (call, out) = Session::new(config, room, now);
        let mut table = Self {
            call,
            asks: Vec::new(),
            out: Vec::new(),
            now,
        };
        table.take(out);
        table
    }

    fn take(&mut self, out: Vec<Output>) {
        for output in out {
            match output {
                Output::Ask(id, request) => self.asks.push((id, request)),
                other => self.out.push(other),
            }
        }
    }

    fn tell(&mut self, input: Input) {
        let out = self.call.handle(self.now, input);
        self.take(out);
    }

    fn pass(&mut self, time: Duration) {
        let end = self.now.running + time;
        while let Some(at) = self.call.wake_at().filter(|at| *at <= end) {
            self.set_clock(at);
            self.tell(Input::Time);
            self.answer_all_routine();
        }
        self.set_clock(end);
    }

    fn set_clock(&mut self, at: Duration) {
        let step = at.saturating_sub(self.now.running);
        self.now.running += step;
        self.now.wall_ms += u64::try_from(step.as_millis()).unwrap_or(0);
    }

    fn answer_all_routine(&mut self) {
        while self.answer(|it| matches!(it, Request::Restart { .. }), Ok(Reply::Done)) {}
    }

    fn asked(&self, is: impl Fn(&Request) -> bool) -> bool {
        self.asks.iter().any(|(_, request)| is(request))
    }

    /// Answers the first open request that `is`.
    fn answer(&mut self, is: impl Fn(&Request) -> bool, result: Result<Reply, Failure>) -> bool {
        let Some(index) = self.asks.iter().position(|(_, request)| is(request)) else {
            return false;
        };
        let (id, _) = self.asks.remove(index);
        self.tell(Input::Answer(id, result));
        true
    }

    fn connect(&mut self) {
        assert!(self.answer(|it| *it == Request::Transports, Ok(transports())));
        // One was asked for a member who is there, before we knew that it is our own server.
        let token = Token {
            url: URL.to_owned(),
            jwt: "jwt".to_owned(),
        };
        let is_token = |it: &Request| matches!(it, Request::Token(_));
        while self.answer(is_token, Ok(Reply::Token(token.clone()))) {}
        let link = self.out.iter().find_map(|it| match it {
            Output::Connect { link, .. } => Some(*link),
            _ => None,
        });
        let identity = match self.call.own.format {
            Format::State => format!("{US}:AVA"),
            Format::Sticky => crate::identity::hashed(&[US, self.call.member_id()]),
        };
        self.tell(Input::Link(
            link.expect("a connection"),
            LinkEvent::Connected {
                identity,
                can_publish: true,
            },
        ));
    }

    fn join(&mut self) {
        let delay_id = "leave".to_owned();
        let scheduled = Ok(Reply::Scheduled { delay_id });
        assert!(self.answer(is_schedule, scheduled));
        assert!(self.answer(is_join, sent("$ava")));
        self.answer_all_routine();
    }

    fn published(&self) -> bool {
        self.out
            .iter()
            .any(|it| matches!(it, Output::PublishOn { .. }))
    }
}

fn sent(id: &str) -> Result<Reply, Failure> {
    Ok(Reply::Sent {
        event_id: id.to_owned(),
    })
}

fn transports() -> Reply {
    Reply::Transports(vec![Transport {
        url: Some(URL.to_owned()),
        service_url: None,
        server_name: None,
    }])
}

fn is_schedule(request: &Request) -> bool {
    matches!(request, Request::Schedule { .. })
}

fn is_event(request: &Request, event_type: &str) -> bool {
    matches!(request, Request::Send(event) if event.event_type == event_type)
}

fn is_join(request: &Request) -> bool {
    matches!(request, Request::Send(event) if [names::STATE_MEMBER, names::MEMBER.send]
        .contains(&event.event_type.as_str())
        && event.content != Value::Object(Default::default())
        && event.content["member"]["membership"] != "leave")
}

fn is_key(request: &Request) -> bool {
    matches!(request, Request::SendKey { .. })
}

fn slot(status: &str) -> RoomEvent {
    RoomEvent {
        event_id: "$slot".to_owned(),
        sender: BEN.to_owned(),
        event_type: names::SLOT.send.to_owned(),
        state_key: Some(names::ROOM_SLOT.to_owned()),
        origin_server_ts: 1,
        content: json!({
            "status": status,
            "application": { "type": "m.call" },
            "encryption": { "type": names::PER_MEMBER.send },
        }),
        origin: Origin::Cleartext,
    }
}

fn message(event_type: &str, content: Value) -> RoomEvent {
    RoomEvent {
        event_id: "$message".to_owned(),
        sender: BEN.to_owned(),
        event_type: event_type.to_owned(),
        state_key: None,
        origin_server_ts: 1_000_000,
        content,
        origin: Origin::Cleartext,
    }
}

#[test]
fn connecting_waits_neither_for_our_membership_nor_for_our_key() {
    let ben = membership(BEN, "BEN", "$ben");
    let mut table = Table::sit(Format::State, CallKind::Group, false, encrypted(vec![ben]));
    // All three lines start at once.
    assert!(table.asked(is_schedule) && table.asked(is_key));
    table.connect();
    assert_eq!(table.call.status(), CallStatus::Connected);
    assert!(table.asked(is_schedule) && table.asked(is_key));
    // Sound waits for the key, but not for long.
    assert!(!table.published());
    table.pass(crate::keys::FIRST_KEY_WITHIN);
    assert!(table.published());
}

#[test]
fn sound_starts_as_soon_as_everybody_has_our_key() {
    let ben = membership(BEN, "BEN", "$ben");
    let mut table = Table::sit(Format::State, CallKind::Group, false, encrypted(vec![ben]));
    table.connect();
    let delivered = Reply::Delivered { failed: Vec::new() };
    assert!(table.answer(is_key, Ok(delivered)));
    assert!(table.published());
    let used = |it: &Output| matches!(it, Output::UseKey { index: 0, .. });
    let published = |it: &Output| matches!(it, Output::PublishOn { .. });
    assert!(table.out.iter().position(used) < table.out.iter().position(published));
}

#[test]
fn a_new_call_is_opened_before_anybody_joins_it() {
    let room = encrypted(Vec::new());
    let mut table = Table::sit(Format::Sticky, CallKind::Group, true, room);
    let is_slot = |it: &Request| is_event(it, names::SLOT.send);
    table.connect();
    let delay_id = "leave".to_owned();
    assert!(table.answer(is_schedule, Ok(Reply::Scheduled { delay_id })));
    assert!(!table.asked(is_join));
    assert!(table.answer(is_slot, sent("$slot")));
    assert!(table.answer(is_join, sent("$ava")));
    // Now the others are told, about an event that is there.
    assert!(table.asked(|it| is_event(it, names::NOTIFICATION.send)));
}

#[test]
fn who_may_not_open_a_call_is_told_so() {
    let room = encrypted(Vec::new());
    let mut table = Table::sit(Format::Sticky, CallKind::Group, true, room);
    let no = Err(Failure::Forbidden("no".to_owned()));
    assert!(table.answer(|it| is_event(it, names::SLOT.send), no));
    assert_eq!(
        table.call.status(),
        CallStatus::Ended(EndReason::MayNotStart)
    );
    assert!(!table.asked(is_join));
}

#[test]
fn leaving_before_the_membership_went_out_sends_none() {
    let mut table = Table::sit(Format::Sticky, CallKind::Group, true, encrypted(vec![]));
    let delay_id = "leave".to_owned();
    assert!(table.answer(is_schedule, Ok(Reply::Scheduled { delay_id })));
    table.tell(Input::Leave);
    assert!(!table.asked(is_join) && !table.call.is_over());
    let cancel = |it: &Request| matches!(it, Request::Cancel { .. } | Request::SendNow { .. });
    assert!(table.answer(cancel, Ok(Reply::Done)));
    assert!(table.call.is_over());
}

#[test]
fn a_decline_ends_a_one_to_one_call_and_takes_the_ring_back() {
    let mut table = Table::sit(Format::State, CallKind::Direct, true, encrypted(vec![]));
    table.connect();
    table.join();
    let is_ring = |it: &Request| is_event(it, names::NOTIFICATION.send);
    assert_eq!(table.call.status(), CallStatus::Ringing);
    assert!(table.answer(is_ring, sent("$ring")));
    let relation = json!({ "rel_type": "m.reference", "event_id": "$ring" });
    let decline = json!({ "m.relates_to": relation });
    table.tell(Input::Message(message(names::DECLINE.send, decline)));
    assert_eq!(table.call.status(), CallStatus::Ended(EndReason::Declined));
    let gone = |it: &Output| matches!(it, Output::Disconnect { .. });
    assert!(table.out.iter().any(gone) && table.asked(is_ring));
    assert!(table.answer(|it| matches!(it, Request::SendNow { .. }), Ok(Reply::Done)));
    // The ring still has to be taken back.
    assert!(!table.call.is_over());
    assert!(table.answer(is_ring, sent("$ring2")));
    assert!(table.call.is_over());
}

#[test]
fn after_somebody_left_time_alone_changes_the_key_in_use() {
    let ben = membership(BEN, "BEN", "$ben");
    let cat = membership("@cat:example.org", "CAT", "$cat");
    let both = encrypted(vec![ben.clone(), cat]);
    let mut table = Table::sit(Format::State, CallKind::Group, false, both);
    table.connect();
    let delivered = || Ok(Reply::Delivered { failed: Vec::new() });
    assert!(table.answer(is_key, delivered()));
    table.join();
    table.out.clear();
    table.tell(Input::Room(encrypted(vec![
        ben,
        membership(US, "AVA", "$ava"),
    ])));
    assert!(table.answer(is_key, delivered()));
    let used = |it: &Output| matches!(it, Output::UseKey { index: 1, .. });
    assert!(!table.out.iter().any(used));
    table.pass(crate::keys::DELAY);
    assert!(table.out.iter().any(used));
}

#[test]
fn a_closed_slot_ends_the_call() {
    let mut table = Table::sit(
        Format::Sticky,
        CallKind::Group,
        false,
        encrypted(vec![slot("open")]),
    );
    table.tell(Input::Room(encrypted(vec![slot("closed")])));
    let ended = CallStatus::Ended(EndReason::SlotClosed);
    assert_eq!(table.call.status(), ended);
}

#[test]
fn wishes_need_a_membership_and_reactions_a_pause() {
    let mut table = Table::sit(Format::State, CallKind::Group, false, encrypted(vec![]));
    let react = || Wish::React {
        emoji: "🎉".to_owned(),
        name: "party".to_owned(),
    };
    table.tell(Input::Wish(WishId(1), react()));
    let early = Output::Denied(WishId(1), Denied::NotInCall);
    assert!(table.out.contains(&early));
    table.connect();
    table.join();
    table.tell(Input::Wish(WishId(2), react()));
    assert!(table.answer(|it| is_event(it, names::REACTION), sent("$party")));
    assert!(table.out.contains(&Output::Granted(WishId(2))));
    table.tell(Input::Wish(WishId(3), react()));
    let soon = Output::Denied(WishId(3), Denied::TooSoon);
    assert!(table.out.contains(&soon));
    table.pass(REACTION_SHOWS);
    table.tell(Input::Wish(WishId(4), react()));
    assert!(table.asked(|it| is_event(it, names::REACTION)));
}

#[test]
fn we_are_in_the_list_from_the_start_and_only_once() {
    let ben = membership(BEN, "BEN", "$ben");
    let mut table = Table::sit(
        Format::State,
        CallKind::Group,
        false,
        encrypted(vec![ben.clone()]),
    );
    let names = |table: &Table| -> Vec<_> {
        let all = table.call.participants().into_iter();
        all.map(|it| (it.user_id, it.is_local)).collect()
    };
    let expected = vec![(US.to_owned(), true), (BEN.to_owned(), false)];
    assert_eq!(names(&table), expected);
    let ours = membership(US, "AVA", "$ava");
    table.tell(Input::Room(encrypted(vec![ben, ours])));
    assert_eq!(names(&table), expected);
}

#[test]
#[ignore = "manual timing of a full round of demand identity lookups"]
fn time_identity_lookups() {
    use std::hint::black_box;
    use std::time::Instant;

    for size in [2, 16, 64, 128] {
        let events = (0..size)
            .map(|i| {
                membership(
                    &format!("@user{i}:example.org"),
                    "DEVICE",
                    &format!("$e{i}"),
                )
            })
            .collect();
        let call = Table::sit(Format::State, CallKind::Group, false, encrypted(events)).call;
        assert_eq!(call.members.len(), size);
        let scan = |id: &str| {
            call.members
                .iter()
                .filter(|m| m.id == id)
                .flat_map(crate::identity::candidates)
                .collect::<Vec<_>>()
        };
        for m in &call.members {
            assert_eq!(scan(&m.id), call.identities_of(&m.id));
        }
        let rounds = 1_000;
        let time = |lookup: &dyn Fn(&str)| {
            let start = Instant::now();
            for _ in 0..rounds {
                for member in &call.members {
                    lookup(black_box(&member.id));
                }
            }
            start.elapsed() / rounds
        };
        let before = time(&|id| {
            black_box(scan(id));
        });
        let after = time(&|id| {
            black_box(call.identities_of(id));
        });
        println!("{size} members: scan {before:?}, indexed {after:?}");
    }
}
