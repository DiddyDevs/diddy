//! A call that was already running when Diddy started (#997), on a homeserver
//! that, like a real one, sends an event once per connection.

use std::sync::{Arc, Mutex as StdMutex};

use matrix_sdk::ruma::RoomId;
use matrix_sdk::test_utils::wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any,
};
use serde_json::{Value, json};
use web_time::{Duration, Instant};

use super::oauth::tests::{quit, wait};
use super::*;

const CALL: &str = "!call:x.org";
const QUIET: &str = "!quiet:x.org";
const ALICE: &str = "@alice:x.org";
const BOB: &str = "@bob:x.org";

#[derive(Clone, Default)]
struct Homeserver {
    /// Somebody else is in a call in [`CALL`].
    call: Arc<StdMutex<bool>>,
    /// The same in the older format, as state of the room.
    older_call: Arc<StdMutex<bool>>,
    /// The rooms of each request over a connection that is not the SDK's own.
    asked: Arc<StdMutex<Vec<Vec<String>>>>,
    /// The SDK went on after the answer with the rooms, so they are saved.
    /// `Client::joined_rooms` has them earlier.
    rooms_saved: Arc<StdMutex<bool>>,
}

impl Homeserver {
    fn sync(&self, continued: bool, request: &Value) -> ResponseTemplate {
        let answer = |rooms: Value, sticky: Value| {
            let lists = request["lists"].as_object().into_iter().flatten();
            let lists: serde_json::Map<_, _> = lists
                .map(|(name, _)| (name.clone(), json!({"count": 2})))
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({
                "pos": "1", "rooms": rooms, "lists": lists,
                "extensions": {"org.matrix.msc4354.sticky_events": {"rooms": sticky}},
            }))
        };
        let connection = request["conn_id"].as_str().unwrap();
        if continued && connection == "room-list" {
            *self.rooms_saved.lock().unwrap() = true;
        }
        if continued || connection == "encryption" {
            return answer(json!({}), json!({})).set_delay(Duration::from_millis(200));
        }
        let sticky = |rooms: &[String]| {
            if *self.call.lock().unwrap() && rooms.iter().any(|room| room == CALL) {
                json!({CALL: {"events": [membership()]}})
            } else {
                json!({})
            }
        };
        if connection == "room-list" {
            let rooms = [CALL, QUIET].map(str::to_owned);
            let mut call = room();
            if *self.older_call.lock().unwrap() {
                let state = call["required_state"].as_array_mut().unwrap();
                state.push(older_membership());
            }
            return answer(json!({CALL: call, QUIET: room()}), sticky(&rooms));
        }
        let subscriptions = request["room_subscriptions"].as_object().unwrap();
        // Both are required, and Synapse refuses a request without them.
        let complete =
            |room: &Value| room["required_state"].is_array() && room["timeline_limit"].is_number();
        if !subscriptions.values().all(complete) {
            return ResponseTemplate::new(400).set_body_json(json!({
                "errcode": "M_BAD_JSON", "error": "Missing required field",
            }));
        }
        let mut rooms: Vec<String> = subscriptions.keys().cloned().collect();
        rooms.sort();
        let minimal = json!({"initial": true, "joined_count": 2});
        let answered: serde_json::Map<_, _> = rooms
            .iter()
            .map(|room| (room.clone(), minimal.clone()))
            .collect();
        let sticky = sticky(&rooms);
        self.asked.lock().unwrap().push(rooms);
        answer(answered.into(), sticky)
    }
}

fn membership() -> Value {
    json!({
        "type": "org.matrix.msc4143.rtc.member", "sender": BOB, "event_id": "$member",
        "origin_server_ts": 1,
        "content": {"msc4354_sticky_key": "bob", "slot_id": "m.call#ROOM"},
        "msc4354_sticky": {"duration_ms": 600_000},
        "unsigned": {"msc4354_sticky_duration_ttl_ms": 600_000},
    })
}

fn older_membership() -> Value {
    json!({
        "type": "org.matrix.msc3401.call.member", "state_key": "_@bob:x.org_PHONE_m.call",
        "sender": BOB, "event_id": "$older",
        "origin_server_ts": crate::retention::now_ms(),
        "content": {
            "application": "m.call", "call_id": "", "scope": "m.room", "device_id": "PHONE",
            "expires": 3_600_000,
            "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
            "foci_preferred": [],
        },
    })
}

fn room() -> Value {
    let state = |kind: &str, key: &str, content: Value| {
        json!({
            "type": kind, "state_key": key, "sender": ALICE, "content": content,
            "event_id": format!("${kind}{key}"), "origin_server_ts": 1,
        })
    };
    json!({
        "initial": true, "joined_count": 2,
        "required_state": [
            state("m.room.create", "", json!({"room_version": "11"})),
            state("m.room.name", "", json!({"name": "Music"})),
            state("m.room.member", ALICE, json!({"membership": "join"})),
        ],
        "timeline": [{
            "type": "m.room.message", "sender": BOB, "event_id": "$hello",
            "origin_server_ts": 1, "content": {"msgtype": "m.text", "body": "hello"},
        }],
    })
}

impl Respond for Homeserver {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let ok = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        match request.url.path().rsplit('/').next().unwrap() {
            "versions" => ok(json!({
                "versions": ["v1.12"],
                "unstable_features": {
                    "org.matrix.simplified_msc3575": true, "org.matrix.msc4354": true,
                },
            })),
            "login" if request.method.as_str() == "GET" => {
                ok(json!({"flows": [{"type": "m.login.password"}]}))
            }
            "login" => ok(json!({
                "user_id": ALICE, "device_id": "DEVICE", "access_token": "token",
            })),
            "sync" => {
                let continued = request.url.query_pairs().any(|(name, _)| name == "pos");
                self.sync(continued, &request.body_json().unwrap())
            }
            _ => ResponseTemplate::new(404)
                .set_body_json(json!({"errcode": "M_NOT_FOUND", "error": "no"})),
        }
    }
}

fn until(what: &str, mut reached: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !reached() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn client(core: &Core) -> Client {
    let handle = core.clone();
    wait(core.run(async move { handle.client().await })).unwrap()
}

/// Who is in the room's call, as far as the SDK knows.
fn in_call(client: &Client) -> Vec<String> {
    let room = client.get_room(&RoomId::parse(CALL).unwrap()).unwrap();
    let live = room.sticky_events().live();
    live.iter()
        .map(|event| event.key.sender.to_string())
        .collect()
}

fn start(runtime: &tokio::runtime::Runtime, homeserver: &Homeserver) -> MockServer {
    runtime.block_on(async {
        // Not from wiremock's pool: every request counts here, and a client that
        // another test left running would still ask a pooled server's port.
        let server = MockServer::builder().start().await;
        Mock::given(any())
            .respond_with(homeserver.clone())
            .mount(&server)
            .await;
        server
    })
}

#[test]
fn a_call_from_before_the_start_is_found_and_other_rooms_are_left_alone() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let homeserver = Homeserver::default();
    let server = start(&runtime, &homeserver);
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());

    let (core, _events) = Core::new(paths.clone()).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.uri(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    until("both rooms on disk", || {
        *homeserver.rooms_saved.lock().unwrap()
    });
    assert_eq!(client(&core).joined_rooms().len(), 2);
    quit(core);

    let restart = || {
        homeserver.asked.lock().unwrap().clear();
        let (core, events) = Core::new(paths.clone()).unwrap();
        assert!(wait(core.restore()).unwrap());
        (client(&core), core, events)
    };
    let asked = || homeserver.asked.lock().unwrap().clone();

    // Nobody is in a call: one question, and nothing for the SDK.
    let (restarted, core, _events) = restart();
    until("the question after the start", || !asked().is_empty());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(asked(), [[CALL, QUIET]]);
    assert!(in_call(&restarted).is_empty());
    drop(restarted);
    quit(core);

    // The server has sent it over the SDK's connection and will not again.
    *homeserver.call.lock().unwrap() = true;
    let (restarted, core, _events) = restart();
    until("Bob in the call", || in_call(&restarted) == [BOB]);
    assert_eq!(asked(), [vec![CALL, QUIET], vec![CALL]]);
    drop(restarted);
    quit(core);
}

#[test]
fn a_call_in_the_older_format_is_shown_again_after_a_restart() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let homeserver = Homeserver::default();
    *homeserver.older_call.lock().unwrap() = true;
    let server = start(&runtime, &homeserver);
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::in_dir(dir.path());
    let shown = |events: &async_channel::Receiver<CoreEvent>| {
        until("Bob in the call", || {
            std::iter::from_fn(|| events.try_recv().ok()).any(|event| {
                matches!(event, CoreEvent::Call(crate::CallEvent::RoomCall { room_id, participants })
                    if room_id == CALL && participants == [BOB])
            })
        });
    };

    let (core, events) = Core::new(paths.clone()).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.uri(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    shown(&events);
    quit(core);

    // The sync goes on where it was, so the server does not send it again.
    let (core, events) = Core::new(paths).unwrap();
    assert!(wait(core.restore()).unwrap());
    shown(&events);
    quit(core);
}
