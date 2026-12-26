//! Going back to a room must not load its member list again, and what happened
//! in it meanwhile must still show. Counted against a homeserver that sends
//! member changes as a real one does: not at all for what a sync cut off.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};

use matrix_sdk::ruma::RoomId;
use matrix_sdk::test_utils::wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any,
};
use serde_json::{Value, json};
use web_time::{Duration, Instant};

use super::*;

const A: &str = "!aaa:x.org";
const B: &str = "!bbb:x.org";
const ALICE: &str = "@alice:x.org";
const BOB: &str = "@bob:x.org";

#[derive(Clone, Default)]
struct Homeserver(Arc<StdMutex<OnServer>>);

#[derive(Default)]
struct OnServer {
    /// Bob's name in each room.
    bob: BTreeMap<&'static str, String>,
    /// How often each room's members were asked for.
    fetched: BTreeMap<&'static str, usize>,
    /// The subscriptions of the newest request of the room list.
    subscribed: BTreeSet<String>,
    /// What the next response of the room list says about rooms.
    news: Vec<(&'static str, Value)>,
    /// The next request with a position is told that the session is gone.
    expire: bool,
    events: usize,
}

fn member(room: &str, user: &str, name: &str, membership: &str, event: usize) -> Value {
    json!({
        "type": "m.room.member", "state_key": user, "sender": user, "room_id": room,
        "event_id": format!("$member{event}"), "origin_server_ts": 1,
        "content": {"membership": membership, "displayname": name},
    })
}

fn message(event: usize) -> Value {
    json!({
        "type": "m.room.message", "sender": ALICE, "origin_server_ts": 1,
        "event_id": format!("$message{event}"),
        "content": {"msgtype": "m.text", "body": "hello"},
    })
}

impl Homeserver {
    fn state(&self) -> MutexGuard<'_, OnServer> {
        self.0.lock().unwrap()
    }

    /// Bob renames and a sync has more than it delivers: the change is in
    /// neither the timeline nor the state of the response.
    fn rename_unseen(&self, room: &'static str, name: &str) {
        let mut server = self.state();
        server.bob.insert(room, name.to_owned());
        server.events += 1;
        let update = json!({"limited": true, "timeline": [message(server.events)]});
        server.news.push((room, update));
    }

    fn remove_alice(&self, room: &'static str) {
        let mut server = self.state();
        server.events += 1;
        let left = member(room, ALICE, "Alice", "leave", server.events);
        let update = json!({"membership": "leave", "required_state": [left]});
        server.news.push((room, update));
    }

    fn fetched(&self, room: &str) -> usize {
        self.state().fetched.get(room).copied().unwrap_or(0)
    }

    fn sync(&self, pos: Option<&str>, request: &Value) -> ResponseTemplate {
        if request["conn_id"] != "room-list" {
            let delay = Duration::from_millis(500);
            return ok(json!({"pos": "0", "rooms": {}})).set_delay(delay);
        }
        let mut server = self.state();
        let subscriptions = request["room_subscriptions"].as_object();
        server.subscribed = subscriptions
            .into_iter()
            .flatten()
            .map(|(room, _)| room.clone())
            .collect();
        let lists = request["lists"].as_object().into_iter().flatten();
        let lists: serde_json::Map<_, _> = lists
            .map(|(name, _)| (name.clone(), json!({"count": 2})))
            .collect();
        let pos = pos.map(|pos| pos.parse::<usize>().unwrap());
        if pos.is_some() && std::mem::take(&mut server.expire) {
            return refusal(400, "M_UNKNOWN_POS");
        }
        let mut rooms = serde_json::Map::new();
        if pos.is_none() {
            for room in [A, B] {
                let name = server.bob.get(room).map_or("Bob", String::as_str);
                let state = [
                    json!({
                        "type": "m.room.create", "state_key": "", "sender": ALICE,
                        "event_id": "$create", "origin_server_ts": 1,
                        "content": {"room_version": "11"},
                    }),
                    member(room, ALICE, "Alice", "join", 0),
                    member(room, BOB, name, "join", 1),
                ];
                rooms.insert(
                    room.to_owned(),
                    json!({
                        "initial": true, "joined_count": 2, "limited": true,
                        "required_state": state, "timeline": [message(0)],
                    }),
                );
            }
        }
        for (room, update) in server.news.drain(..) {
            rooms.insert(room.to_owned(), update);
        }
        let next = pos.map_or(0, |pos| pos + 1);
        let delay = Duration::from_millis(if rooms.is_empty() { 50 } else { 0 });
        ok(json!({"pos": next.to_string(), "rooms": rooms, "lists": lists})).set_delay(delay)
    }

    fn members(&self, path: &str) -> ResponseTemplate {
        let room = if path.contains("aaa") { A } else { B };
        let mut server = self.state();
        *server.fetched.entry(room).or_default() += 1;
        let name = server.bob.get(room).map_or("Bob", String::as_str);
        ok(json!({"chunk": [
            member(room, ALICE, "Alice", "join", 0),
            member(room, BOB, name, "join", 100 + server.events),
        ]}))
    }
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn refusal(status: u16, errcode: &str) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(json!({"errcode": errcode, "error": "no"}))
}

impl Respond for Homeserver {
    fn respond(&self, request: &Request) -> ResponseTemplate {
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
            "members" => self.members(path),
            _ => refusal(404, "M_NOT_FOUND"),
        }
    }
}

async fn until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while !holds() {
        assert!(Instant::now() < deadline, "never: {what}");
        crate::tasks::time::sleep(Duration::from_millis(20)).await;
    }
}

struct App {
    server: Homeserver,
    core: Core,
}

impl App {
    async fn subscribed(&self, rooms: &[&str]) {
        let wanted: BTreeSet<String> = rooms.iter().map(|room| (*room).to_owned()).collect();
        until(&format!("subscribed to {rooms:?}"), || {
            self.server.state().subscribed == wanted
        })
        .await;
    }

    /// What the UI does to go from one room to another, then what its member
    /// list does. Returns Bob's name there.
    async fn show(&self, from: Option<&str>, to: &str) -> String {
        if let Some(from) = from {
            self.core.close_room(from.to_owned()).await.unwrap();
        }
        self.core.open_room(to.to_owned()).await.unwrap();
        let members = self.core.room_members(to.to_owned()).await.unwrap();
        let bob = members.members.into_iter().find(|m| m.user_id == BOB);
        bob.and_then(|bob| bob.display_name).unwrap()
    }

    /// Waits until the client knows both rooms.
    async fn joined(&self) {
        let client = self.core.client().await.unwrap();
        until("the rooms", || client.joined_rooms().len() == 2).await;
    }

    async fn needs_members(&self, room: &str) {
        let client = self.core.client().await.unwrap();
        let room = client.get_room(&RoomId::parse(room).unwrap()).unwrap();
        until("members marked missing", || !room.are_members_synced()).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn going_back_to_a_room_loads_no_member_list() {
    let homeserver = Homeserver::default();
    // Not from wiremock's pool: every request counts here.
    let server = MockServer::builder().start().await;
    Mock::given(any())
        .respond_with(homeserver.clone())
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    core.login(LoginRequest {
        homeserver: server.uri(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    })
    .await
    .unwrap();
    let app = App {
        server: homeserver.clone(),
        core,
    };
    app.joined().await;

    app.show(None, A).await;
    app.show(Some(A), B).await;
    // Not necessarily one each: on a first visit the list may arrive before the
    // subscription calls it missing.
    let first = (homeserver.fetched(A), homeserver.fetched(B));
    app.show(Some(B), A).await;
    app.show(Some(A), B).await;
    assert_eq!((homeserver.fetched(A), homeserver.fetched(B)), first);
    app.subscribed(&[A, B]).await;

    // A change in a room that is subscribed but not shown, cut off by the sync.
    homeserver.rename_unseen(A, "Robert");
    app.needs_members(A).await;
    assert_eq!(app.show(Some(B), A).await, "Robert");
    assert_eq!(homeserver.fetched(A), first.0 + 1);

    // The session ends: nothing that was subscribed can be trusted any more.
    homeserver.state().bob.insert(B, "Bobby".to_owned());
    homeserver.state().expire = true;
    until("a new session", || {
        !homeserver.state().expire && homeserver.state().subscribed.is_empty()
    })
    .await;
    assert_eq!(app.show(Some(A), B).await, "Bobby");
    app.subscribed(&[A, B]).await;

    // Nobody looks: only the room on screen stays.
    app.core.release_memory();
    app.subscribed(&[B]).await;

    // A new session on empty caches knows nothing of the old subscriptions.
    app.core.close_room(B.to_owned()).await.unwrap();
    app.show(None, A).await;
    app.core.clear_cache().await.unwrap();
    app.joined().await;
    app.show(None, B).await;
    app.subscribed(&[B]).await;
    app.show(Some(B), A).await;

    // A room the user was removed from goes with the next switch.
    homeserver.remove_alice(B);
    let client = app.core.client().await.unwrap();
    let removed = client.get_room(&RoomId::parse(B).unwrap()).unwrap();
    until("removed", || removed.state() == matrix_sdk::RoomState::Left).await;
    app.core.close_room(A.to_owned()).await.unwrap();
    app.subscribed(&[A]).await;
}
