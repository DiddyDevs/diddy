//! Bots on a homeserver that, like a real one, sends a client only the state
//! events it asks for (#916).

use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::test_utils::wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any,
};
use serde_json::{Value, json};
use web_time::Duration;

use super::*;
use crate::bot_announcements::BOT_EVENT;
use crate::bot_commands::COMMANDS_EVENT;

const ROOM: &str = "!room:x.org";
const ALICE: &str = "@alice:x.org";
const BOT: &str = "@bot:x.org";

#[derive(Clone, Default)]
struct Homeserver(Arc<StdMutex<RoomOnServer>>);

#[derive(Default)]
struct RoomOnServer {
    state: Vec<Value>,
    timeline: Vec<Value>,
    /// The room's next update says that there was more than it has.
    gap: bool,
    /// Answers no request about bots.
    refuses: bool,
    /// Requests about bots so far.
    asked: usize,
}

impl Homeserver {
    /// With Alice in a room, signed in.
    async fn start() -> (Self, MockServer, tempfile::TempDir, Core, Events) {
        let homeserver = Self::default();
        homeserver.set("m.room.create", "", ALICE, json!({"room_version": "11"}));
        homeserver.set("m.room.name", "", ALICE, json!({"name": "Music"}));
        for user in [ALICE, BOT] {
            homeserver.set("m.room.member", user, user, json!({"membership": "join"}));
        }
        homeserver.say("hello");
        // Not from wiremock's pool: the core outlives the test and keeps asking,
        // and a pooled server's port goes to the next test.
        let server = MockServer::builder().start().await;
        Mock::given(any())
            .respond_with(homeserver.clone())
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        (homeserver, server, dir, core, Events(events))
    }

    fn room(&self) -> MutexGuard<'_, RoomOnServer> {
        self.0.lock().unwrap()
    }

    /// Changes the state without telling anyone who does not ask.
    fn set(&self, kind: &str, key: &str, sender: &str, content: Value) -> Value {
        let mut room = self.room();
        let event = json!({
            "type": kind, "state_key": key, "sender": sender, "content": content,
            "event_id": format!("$state{}", room.state.len() + room.timeline.len()),
            "origin_server_ts": 1,
        });
        room.state
            .retain(|old| old["type"] != kind || old["state_key"] != key);
        room.state.push(event.clone());
        event
    }

    /// The same as it usually goes: the event comes by in the timeline.
    fn announce(&self, kind: &str, user: &str, content: Value) {
        let event = self.set(kind, user, user, content);
        self.room().timeline.push(event);
    }

    fn say(&self, text: &str) {
        let mut room = self.room();
        let event = json!({
            "type": "m.room.message", "sender": ALICE, "origin_server_ts": 1,
            "event_id": format!("$message{}", room.timeline.len()),
            "content": {"msgtype": "m.text", "body": text},
        });
        room.timeline.push(event);
    }

    fn sync(&self, pos: Option<&str>, request: &Value) -> ResponseTemplate {
        let answer = |rooms: Value, pos: usize| {
            let lists = request["lists"].as_object().into_iter().flatten();
            let lists: serde_json::Map<_, _> = lists
                .map(|(name, _)| (name.clone(), json!({"count": 1})))
                .collect();
            let body = json!({"pos": pos.to_string(), "rooms": rooms, "lists": lists});
            ResponseTemplate::new(200).set_body_json(body)
        };
        let mut room = self.room();
        let wanted = [
            &request["lists"]["all_rooms"],
            &request["room_subscriptions"][ROOM],
        ];
        let wanted: Vec<_> = wanted
            .iter()
            .filter_map(|room| room["required_state"].as_array())
            .flatten()
            .collect();
        let state: Vec<_> = (room.state.iter())
            .filter(|event| {
                wanted.iter().any(|pair| {
                    pair[0] == event["type"]
                        && (pair[1] == event["state_key"]
                            || ["*", "$LAZY"].contains(&pair[1].as_str().unwrap()))
                })
            })
            .collect();
        match request["conn_id"].as_str() {
            Some("room-list") => {
                let seen = pos.map_or(room.timeline.len() - 1, |pos| pos.parse().unwrap());
                let now = room.timeline.len();
                if seen == now {
                    return answer(json!({}), now).set_delay(Duration::from_millis(50));
                }
                let mut update = json!({
                    "timeline": room.timeline[seen..],
                    "limited": pos.is_none() || room.gap,
                    "joined_count": 2,
                });
                if pos.is_none() {
                    update["initial"] = json!(true);
                    update["required_state"] = json!(state);
                }
                room.gap = false;
                answer(json!({ROOM: update}), now)
            }
            Some("encryption") => answer(json!({}), 0).set_delay(Duration::from_millis(500)),
            _ => {
                let answer = answer(json!({ROOM: {"initial": true, "required_state": state}}), 0);
                room.asked += 1;
                if room.refuses {
                    refusal(403, "M_FORBIDDEN")
                } else {
                    answer
                }
            }
        }
    }
}

fn refusal(status: u16, errcode: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"errcode": errcode, "error": "no"}))
}

impl Respond for Homeserver {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        let path = request.url.path();
        match path.rsplit('/').next().unwrap() {
            "versions" => ok(json!({
                "versions": ["v1.12"],
                "unstable_features": {"org.matrix.simplified_msc3575": true},
            })),
            "login" if request.method.as_str() == "GET" => {
                ok(json!({"flows": [{"type": "m.login.password"}]}))
            }
            "login" => ok(json!({
                "user_id": ALICE, "device_id": "DEVICE", "access_token": "token",
            })),
            "sync" => {
                let mut query = request.url.query_pairs();
                let pos = query.find(|(name, _)| name == "pos").map(|(_, pos)| pos);
                self.sync(pos.as_deref(), &request.body_json().unwrap())
            }
            _ => refusal(404, "M_NOT_FOUND"),
        }
    }
}

struct Events(async_channel::Receiver<CoreEvent>);

impl Events {
    /// The first event from now on that `pick` finds something in.
    async fn wait<T>(&self, what: &str, pick: impl Fn(CoreEvent) -> Option<T>) -> T {
        let found = async {
            loop {
                if let Some(found) = pick(self.0.recv().await.unwrap()) {
                    return found;
                }
            }
        };
        crate::tasks::time::timeout(Duration::from_secs(60), found)
            .await
            .unwrap_or_else(|_| panic!("nothing came: {what}"))
    }

    /// The room's bots in the timeline are exactly these.
    async fn bots(&self, bots: &[&str]) {
        self.wait(&format!("bots {bots:?}"), |event| match event {
            CoreEvent::RoomSenders { senders, .. } => [BOT, ALICE, "@new:x.org"]
                .iter()
                .all(|user| senders.is_bot(user) == bots.contains(user))
                .then_some(()),
            _ => None,
        })
        .await;
    }
}

async fn sign_in(core: &Core, server: &MockServer, events: &Events) -> Room {
    core.login(LoginRequest {
        homeserver: server.uri(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    })
    .await
    .unwrap();
    events
        .wait("the room", |event| match event {
            CoreEvent::Rooms(rooms) => (!rooms.is_empty()).then_some(()),
            _ => None,
        })
        .await;
    let client = core.client().await.unwrap();
    client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap()
}

/// The names of the commands the `!` menu offers.
async fn commands(core: &Core) -> Vec<String> {
    let lists = core.bot_commands(ROOM.to_owned()).await.unwrap();
    (lists.into_iter().flat_map(|list| list.commands))
        .map(|command| command.name)
        .collect()
}

fn list(command: &str) -> Value {
    json!({"v": 1, "prefix": "!", "commands": [{"name": command}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_shows_in_the_menu_the_timeline_and_the_member_list() {
    let (homeserver, server, _dir, core, events) = Homeserver::start().await;
    homeserver.set(BOT_EVENT, BOT, BOT, json!({"v": 1}));
    homeserver.set(COMMANDS_EVENT, BOT, BOT, list("play"));
    let room = sign_in(&core, &server, &events).await;

    // Sync brings what the SDK asks for, and that is not the bot.
    let stored = async |kind: &str| {
        let kind = StateEventType::from(kind);
        room.get_state_events(kind).await.unwrap().len()
    };
    assert_eq!(stored("m.room.name").await, 1);
    assert_eq!(stored(BOT_EVENT).await + stored(COMMANDS_EVENT).await, 0);

    assert_eq!(commands(&core).await, ["play"]);
    core.open_room(ROOM.to_owned()).await.unwrap();
    events.bots(&[BOT]).await;
    core.open_members(ROOM.to_owned());
    let bots = events
        .wait("members", |event| match event {
            CoreEvent::Members { result, .. } => Some(result.unwrap().members),
            _ => None,
        })
        .await
        .into_iter()
        .filter(|member| member.bot)
        .map(|member| member.user_id);
    assert_eq!(bots.collect::<Vec<_>>(), [BOT]);

    // Changes come with sync, without asking again.
    let asked = homeserver.room().asked;
    homeserver.announce(COMMANDS_EVENT, BOT, list("pause"));
    homeserver.announce(BOT_EVENT, "@new:x.org", json!({"v": 1}));
    events.bots(&[BOT, "@new:x.org"]).await;
    assert_eq!(commands(&core).await, ["pause"]);
    homeserver.announce(COMMANDS_EVENT, BOT, json!({}));
    homeserver.announce(BOT_EVENT, BOT, json!({}));
    events.bots(&["@new:x.org"]).await;
    assert_eq!(commands(&core).await, [""; 0]);
    assert_eq!(homeserver.room().asked, asked);

    // One that sync left out: the server is asked again.
    homeserver.set(BOT_EVENT, BOT, BOT, json!({"v": 1}));
    homeserver.room().gap = true;
    homeserver.say("much later");
    events.bots(&[BOT, "@new:x.org"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_refuses_is_not_asked_at_every_key() {
    let (homeserver, server, _dir, core, events) = Homeserver::start().await;
    homeserver.room().refuses = true;
    sign_in(&core, &server, &events).await;
    for _ in 0..10 {
        assert_eq!(commands(&core).await, [""; 0]);
    }
    // Once, and once more if the first sync was still coming in.
    assert!(homeserver.room().asked <= 2);

    // What sync brings shows all the same.
    core.open_room(ROOM.to_owned()).await.unwrap();
    homeserver.announce(COMMANDS_EVENT, BOT, list("play"));
    events.bots(&[BOT]).await;
    assert_eq!(commands(&core).await, ["play"]);
}
