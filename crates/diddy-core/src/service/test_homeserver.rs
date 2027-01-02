//! A homeserver that, like a real one, sends a client only the state events it
//! asks for.

pub(super) fn login_request(homeserver: String) -> super::LoginRequest {
    super::LoginRequest {
        homeserver,
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }
}

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use matrix_sdk::test_utils::wiremock::{
    Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any,
};
use serde_json::{Value, json};
use web_time::Duration;

use super::*;

/// Every room has these two in it.
pub(super) const ALICE: &str = "@alice:x.org";
pub(super) const BOT: &str = "@bot:x.org";

#[derive(Clone, Default)]
pub(super) struct Homeserver(Arc<Mutex<Rooms>>);

#[derive(Default)]
pub(super) struct Rooms {
    /// By room, the current events.
    state: Vec<(String, Value)>,
    timeline: Vec<(String, Value)>,
    /// How many rooms sync says there are; 1 if `None`.
    pub(super) total: Option<usize>,
    /// Comes with the first sync.
    pub(super) account_data: Vec<Value>,
    /// The next updates say that there was more than they have.
    pub(super) gap: bool,
    /// Alice's global profile; `None` if she has none.
    pub(super) profile: Option<Value>,
    /// Answers no request for a profile.
    pub(super) profiles_fail: bool,
    /// Answers no request for state that the app makes itself.
    pub(super) refuses: bool,
    /// Those requests so far, as the rooms they were about.
    pub(super) asked: Vec<Vec<String>>,
    /// How often a client asked for all members of a room; `None` refuses it.
    /// Only for tests with one room.
    pub(super) members_asked: Option<usize>,
}

impl Homeserver {
    /// With Alice in `room`, to sign in as.
    pub(super) async fn start(room: &str) -> (Self, MockServer, tempfile::TempDir, Core, Events) {
        let homeserver = Self::default();
        homeserver.add_room(room, json!({}));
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

    pub(super) fn add_room(&self, room: &str, mut creation: Value) {
        creation["room_version"] = json!("11");
        self.set(room, "m.room.create", "", ALICE, creation);
        self.set(room, "m.room.name", "", ALICE, json!({"name": room}));
        for user in [ALICE, BOT] {
            let content = json!({"membership": "join"});
            self.set(room, "m.room.member", user, user, content);
        }
        self.say(room, "hello");
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Rooms> {
        self.0.lock().unwrap()
    }

    /// Changes the state without telling anyone who does not ask.
    pub(super) fn set(
        &self,
        room: &str,
        kind: &str,
        key: &str,
        sender: &str,
        content: Value,
    ) -> Value {
        let mut rooms = self.lock();
        let event = json!({
            "type": kind, "state_key": key, "sender": sender, "content": content,
            "event_id": format!("$state{}", rooms.state.len() + rooms.timeline.len()),
            "origin_server_ts": 1,
        });
        rooms.state.retain(|(in_room, old)| {
            in_room != room || old["type"] != kind || old["state_key"] != key
        });
        rooms.state.push((room.to_owned(), event.clone()));
        event
    }

    /// The same as it usually goes: the event comes by in the timeline.
    pub(super) fn send(&self, room: &str, kind: &str, key: &str, sender: &str, content: Value) {
        let event = self.set(room, kind, key, sender, content);
        self.lock().timeline.push((room.to_owned(), event));
    }

    pub(super) fn say(&self, room: &str, text: &str) {
        let mut rooms = self.lock();
        let event = json!({
            "type": "m.room.message", "sender": ALICE, "origin_server_ts": 1,
            "event_id": format!("$message{}", rooms.timeline.len()),
            "content": {"msgtype": "m.text", "body": text},
        });
        rooms.timeline.push((room.to_owned(), event));
    }

    fn sync(&self, pos: Option<&str>, request: &Value) -> ResponseTemplate {
        let mut rooms = self.lock();
        let (first, account_data) = (pos.is_none(), rooms.account_data.clone());
        let total = rooms.total.unwrap_or(1);
        let answer = |updates: Value, pos: usize| {
            let lists = request["lists"].as_object().into_iter().flatten();
            let lists: serde_json::Map<_, _> = lists
                .map(|(name, _)| (name.clone(), json!({"count": total})))
                .collect();
            let mut body = json!({"pos": pos.to_string(), "rooms": updates, "lists": lists});
            if request["extensions"]["account_data"]["enabled"] == true && first {
                body["extensions"] = json!({"account_data": {"global": account_data}});
            }
            ResponseTemplate::new(200).set_body_json(body)
        };
        let all: BTreeSet<_> = rooms.state.iter().map(|(room, _)| room.clone()).collect();
        let subscriptions = &request["room_subscriptions"];
        let state_of = |room: &str| -> Vec<Value> {
            let wanted = [&request["lists"]["all_rooms"], &subscriptions[room]];
            let wanted: Vec<_> = (wanted.iter())
                .filter_map(|wanted| wanted["required_state"].as_array())
                .flatten()
                .collect();
            let events = rooms.state.iter().filter(|(in_room, event)| {
                in_room == room
                    && wanted.iter().any(|pair| {
                        pair[0] == event["type"]
                            && (pair[1] == event["state_key"]
                                || ["*", "$LAZY"].contains(&pair[1].as_str().unwrap()))
                    })
            });
            events.map(|(_, event)| event.clone()).collect()
        };
        match request["conn_id"].as_str() {
            Some("room-list") => {
                let now = rooms.timeline.len();
                let seen = pos.map(|pos| pos.parse().unwrap());
                let mut updates = json!({});
                for room in &all {
                    let events = rooms.timeline.iter().skip(seen.unwrap_or(0));
                    let mut events: Vec<_> = events
                        .filter(|(in_room, _)| in_room == room)
                        .map(|(_, event)| event.clone())
                        .collect();
                    if seen.is_none() {
                        events.drain(..events.len() - 1);
                    } else if events.is_empty() {
                        continue;
                    }
                    // Later on only what has changed.
                    let mut state = state_of(room);
                    state.retain(|event| seen.is_none() || events.contains(event));
                    let mut update = json!({
                        "timeline": events,
                        "limited": seen.is_none() || rooms.gap,
                        "joined_count": 2,
                        "required_state": state,
                    });
                    if seen.is_none() {
                        update["initial"] = json!(true);
                    }
                    updates[room] = update;
                }
                if seen == Some(now) {
                    return answer(updates, now).set_delay(Duration::from_millis(50));
                }
                rooms.gap = false;
                answer(updates, now)
            }
            Some("encryption") => answer(json!({}), 0).set_delay(Duration::from_millis(500)),
            _ => {
                let asked = subscriptions.as_object().unwrap().keys();
                let asked: Vec<_> = asked.cloned().collect();
                let answers: serde_json::Map<_, _> = (asked.iter())
                    .filter(|room| all.contains(*room))
                    .map(|room| {
                        let state = state_of(room);
                        (
                            room.clone(),
                            json!({"initial": true, "required_state": state}),
                        )
                    })
                    .collect();
                rooms.asked.push(asked);
                if rooms.refuses {
                    refusal(403, "M_FORBIDDEN")
                } else {
                    answer(answers.into(), 0)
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
        if path.contains("/profile/") {
            let rooms = self.lock();
            return match &rooms.profile {
                // As with Synapse's `require_auth_for_profile_requests`.
                _ if !request.headers.contains_key("authorization") => {
                    refusal(401, "M_MISSING_TOKEN")
                }
                _ if rooms.profiles_fail => refusal(500, "M_UNKNOWN"),
                Some(profile) => ok(profile.clone()),
                None => refusal(404, "M_NOT_FOUND"),
            };
        }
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
            "members" => {
                let mut rooms = self.lock();
                let Some(asked) = &mut rooms.members_asked else {
                    return refusal(404, "M_NOT_FOUND");
                };
                *asked += 1;
                let members = (rooms.state.iter())
                    .filter(|(_, event)| event["type"] == "m.room.member")
                    .map(|(room, event)| {
                        let mut event = event.clone();
                        event["room_id"] = json!(room);
                        event
                    });
                ok(json!({"chunk": members.collect::<Vec<_>>()}))
            }
            "sync" => {
                let mut query = request.url.query_pairs();
                let pos = query.find(|(name, _)| name == "pos").map(|(_, pos)| pos);
                self.sync(pos.as_deref(), &request.body_json().unwrap())
            }
            _ => refusal(404, "M_NOT_FOUND"),
        }
    }
}

/// Returns once `done` says so.
pub(super) async fn until(what: &str, done: impl AsyncFn() -> bool) {
    let waiting = async {
        while !done().await {
            crate::tasks::time::sleep(Duration::from_millis(20)).await;
        }
    };
    crate::tasks::time::timeout(Duration::from_secs(60), waiting)
        .await
        .unwrap_or_else(|_| panic!("did not happen: {what}"));
}

pub(super) struct Events(pub(super) async_channel::Receiver<CoreEvent>);

impl Events {
    /// The first event from now on that `pick` finds something in.
    pub(super) async fn wait<T>(&self, what: &str, pick: impl Fn(CoreEvent) -> Option<T>) -> T {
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
}

/// Signs Alice in and waits until the core has taken over the first response of
/// sync. That one leaves events out, so handling it late has the core ask the
/// server once more, in the middle of a test that counts.
pub(super) async fn sign_in(
    homeserver: &Homeserver,
    core: &Core,
    server: &MockServer,
    events: &Events,
) -> Client {
    core.login(crate::service::test_homeserver::login_request(server.uri()))
        .await
        .unwrap();
    let rooms = async |what: &str, name: Option<&str>| {
        events
            .wait(what, |event| match event {
                CoreEvent::Rooms(rooms) => rooms
                    .iter()
                    .any(|room| name.is_none_or(|name| room.name == name))
                    .then_some(()),
                _ => None,
            })
            .await;
    };
    // This list may come from what is stored, before any response is handled.
    rooms("the rooms", None).await;
    // The one after a second response does not.
    let renamed = homeserver.lock().state[0].0.clone();
    let name = json!({"name": "renamed"});
    homeserver.send(&renamed, "m.room.name", "", ALICE, name);
    rooms("the new name", Some("renamed")).await;
    core.client().await.unwrap()
}
