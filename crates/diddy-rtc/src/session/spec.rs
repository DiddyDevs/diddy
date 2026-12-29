//! Joining and leaving a call with somebody in it, with the answers of the servers in every order.

use diddy_spec::{Model, Rule, check};
use serde_json::{Value, json};

use super::*;
use crate::names;
use crate::port::{MediaKey, Origin, Place, RoomEvent, Token, Transport};

const US: &str = "@ava:example.org";
const BEN: &str = "@ben:example.org";
const URL: &str = "wss://media.example.org";
const SERVICE: &str = "https://media.example.org/jwt";
/// How often time goes on to what is due next, before and after hanging up.
const TICKS: u8 = 2;
/// The servers answer within this time. After half a minute without an answer a call gives up,
/// which the specs of its parts go into.
const PATIENCE: Duration = Duration::from_secs(20);

struct Call;

/// The homeserver and the media server, as far as they have answered.
#[derive(Clone, Debug, Default)]
struct World {
    ours: bool,
    /// A leave is scheduled.
    armed: bool,
    /// Ben got a key of ours, by its index.
    delivered: BTreeSet<u8>,
    /// Keys set for our identity, and the one in use.
    set: BTreeSet<u8>,
    in_use: Option<u8>,
    open: BTreeSet<LinkId>,
    connecting: BTreeSet<LinkId>,
    publishing: bool,
}

#[derive(Clone, Debug)]
struct State {
    call: Session,
    world: World,
    pending: Vec<(RequestId, Request)>,
    now: Duration,
    ticks: u8,
    left: bool,
    join_unguarded: bool,
    published_unkeyed: bool,
    early_connection: bool,
}

#[derive(Clone, Debug)]
enum Action {
    /// The server does what was asked and says so.
    Answer(usize),
    Connected(LinkId),
    HangUp,
    Time,
}

fn now(at: Duration) -> Now {
    Now {
        running: at,
        wall_ms: 1_000_000 + u64::try_from(at.as_millis()).unwrap_or(0),
    }
}

pub(super) fn membership(user: &str, device: &str, id: &str) -> RoomEvent {
    RoomEvent {
        event_id: id.to_owned(),
        sender: user.to_owned(),
        event_type: names::STATE_MEMBER.to_owned(),
        state_key: Some(format!("_{user}_{device}_m.call")),
        origin_server_ts: 1_000_000,
        content: json!({
            "application": "m.call", "call_id": "", "device_id": device,
            "focus_active": { "type": "livekit" },
            "foci_preferred": [{ "type": "livekit", "url": URL, "livekit_service_url": SERVICE }],
        }),
        origin: Origin::Cleartext,
    }
}

pub(super) fn make_key(number: u32) -> MediaKey {
    MediaKey(vec![number.to_le_bytes()[0]; 32])
}

fn room(world: &World) -> CallRoom {
    let mut events = vec![membership(BEN, "BEN", "$ben")];
    if world.ours {
        events.push(membership(US, "AVA", "$ava"));
    }
    CallRoom {
        encrypted: true,
        events,
        joined: None,
    }
}

impl State {
    fn take(&mut self, outputs: Vec<Output>) {
        for output in outputs {
            match output {
                Output::Ask(id, request) => {
                    if joins(&request) && !self.world.armed {
                        self.join_unguarded = true;
                    }
                    self.pending.push((id, request));
                }
                Output::Connect { link, .. } => {
                    self.world.connecting.insert(link);
                    self.early_connection |= !self.world.ours && self.world.delivered.is_empty();
                }
                Output::Disconnect { link } => {
                    self.world.connecting.remove(&link);
                    self.world.open.remove(&link);
                    self.world.publishing = false;
                }
                Output::SetKey {
                    identity, index, ..
                } if identity.starts_with(US) => {
                    self.world.set.insert(index);
                }
                Output::UseKey { index, .. } => self.world.in_use = Some(index),
                Output::PublishOn { link } => {
                    let keyed = self
                        .world
                        .in_use
                        .is_some_and(|it| self.world.set.contains(&it));
                    self.published_unkeyed |= !keyed || !self.world.open.contains(&link);
                    self.world.publishing = true;
                }
                _ => {}
            }
        }
    }

    fn tell(&mut self, input: Input) {
        let outputs = self.call.handle(now(self.now), input);
        self.take(outputs);
    }

    fn answer(&mut self, request: &Request) -> Reply {
        match request {
            Request::Send(event) if matches!(event.place, Place::State { .. }) => {
                self.world.ours = event.content != Value::Object(Default::default());
                Reply::Sent {
                    event_id: "$ava".to_owned(),
                }
            }
            Request::Send(_) => Reply::Sent {
                event_id: "$other".to_owned(),
            },
            Request::Schedule { .. } => {
                self.world.armed = true;
                Reply::Scheduled {
                    delay_id: "leave".to_owned(),
                }
            }
            Request::SendNow { .. } => {
                self.world.armed = false;
                self.world.ours = false;
                Reply::Done
            }
            Request::Cancel { .. } => {
                self.world.armed = false;
                Reply::Done
            }
            Request::Restart { .. } | Request::Redact { .. } => Reply::Done,
            Request::SendKey { content, .. } => {
                let index = content.0["media_key"]["index"].as_u64().unwrap_or(999);
                self.world.delivered.extend(u8::try_from(index).ok());
                Reply::Delivered { failed: Vec::new() }
            }
            Request::Token(_) => Reply::Token(Token {
                url: URL.to_owned(),
                jwt: String::new(),
            }),
            Request::Transports => Reply::Transports(vec![Transport {
                url: Some(URL.to_owned()),
                service_url: Some(SERVICE.to_owned()),
                server_name: None,
            }]),
            Request::Hands { .. } => Reply::Events(Vec::new()),
        }
    }
}

fn joins(request: &Request) -> bool {
    matches!(request, Request::Send(event)
        if event.event_type == names::STATE_MEMBER && event.content.get("device_id").is_some())
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let world = World::default();
        let config = Config {
            format: Format::State,
            kind: CallKind::Group,
            announce: false,
            intent: Intent::Audio,
            room_id: "!room".to_owned(),
            us: DeviceAddress {
                user_id: US.to_owned(),
                device_id: "AVA".to_owned(),
            },
            other: None,
            random: [0; 16],
            make_key,
        };
        let (call, outputs) = Session::new(config, room(&world), now(Duration::ZERO));
        let mut state = State {
            call,
            world,
            pending: Vec::new(),
            now: Duration::ZERO,
            ticks: 0,
            left: false,
            join_unguarded: false,
            published_unkeyed: false,
            early_connection: false,
        };
        state.take(outputs);
        // What nobody waits for makes no difference in which order.
        state
            .pending
            .retain(|(_, request)| !matches!(request, Request::Hands { .. }));
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions: Vec<_> = (0..s.pending.len()).map(Action::Answer).collect();
        actions.extend(s.world.connecting.iter().copied().map(Action::Connected));
        if !s.left {
            actions.push(Action::HangUp);
        }
        if s.ticks < TICKS && s.call.wake_at().is_some_and(|at| at < PATIENCE) {
            actions.push(Action::Time);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Answer(_) | Action::Connected(_) | Action::Time
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        match action {
            Action::Answer(index) => {
                let (id, request) = s.pending.remove(*index);
                let before = s.world.ours;
                let reply = s.answer(&request);
                s.tell(Input::Answer(id, Ok(reply)));
                if s.world.ours != before {
                    s.tell(Input::Room(room(&s.world)));
                }
            }
            Action::Connected(link) => {
                s.world.connecting.remove(link);
                s.world.open.insert(*link);
                s.tell(Input::Link(
                    *link,
                    LinkEvent::Connected {
                        identity: format!("{US}:AVA"),
                        can_publish: true,
                    },
                ));
            }
            Action::HangUp => {
                s.left = true;
                s.ticks = 0;
                s.tell(Input::Leave);
            }
            Action::Time => {
                s.ticks += 1;
                s.now = s.now.max(s.call.wake_at().unwrap_or(s.now));
                s.tell(Input::Time);
            }
        }
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "media names follow current memberships",
                "□ (names = candidates of the current members)",
                |_, s: &State| s.call.identities == crate::identity::by_member(&s.call.members),
            ),
            Rule::always(
                "we never join without a leave that outlives us",
                "□ (join sent ⇒ leave scheduled)",
                |_, s: &State| !s.join_unguarded,
            ),
            Rule::always(
                "nothing is published before our key is set and in use",
                "□ (publishing ⇒ connected ∧ key in use ∈ keys set)",
                |_, s: &State| !s.published_unkeyed,
            ),
            Rule::settled(
                "whoever stays ends up publishing",
                "◇□ (¬left ⇒ publishing ∧ ours)",
                |_, s: &State| s.left || (s.world.publishing && s.world.ours),
            ),
            Rule::settled(
                "whoever hangs up leaves nothing behind",
                "◇□ (left ⇒ over ∧ ¬ours ∧ ¬armed ∧ no connection)",
                |_, s: &State| {
                    let w = &s.world;
                    let gone = !w.ours && !w.armed && w.open.is_empty() && w.connecting.is_empty();
                    !s.left || (s.call.is_over() && gone)
                },
            ),
            Rule::possible(
                "we connect while our membership and key are still on their way (#1000)",
                "∃◇ (connecting ∧ ¬ours ∧ ¬delivered)",
                |_, s: &State| s.early_connection,
            ),
        ]
    }
}

#[test]
fn a_call_is_joined_and_left_in_any_order_of_answers() {
    check(&Call);
}
