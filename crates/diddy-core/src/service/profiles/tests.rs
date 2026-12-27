//! The profile I/O against a mock homeserver on the loopback interface: what
//! the history scan asks for and picks, how a profile is written into the
//! different kinds of options rooms, and what a save sends.
//!
//! Decrypting is the SDK's job and not covered: here an event that cannot be
//! decrypted only has to be skipped.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::ruma::api::MatrixVersion;
use matrix_sdk::ruma::{device_id, user_id};
use matrix_sdk::{SessionMeta, SessionTokens};

use super::*;
use crate::AppPaths;

const ROOM: &str = "!options:mock";
const ME: &str = "@me:mock";
const ALICE: &str = "@alice:mock";

#[test]
fn the_scan_asks_for_one_sender_and_takes_the_newest_profile() {
    let server = MockServer::start(RoomKind::default());
    server.set_history(vec![
        // Cannot be decrypted: skipped, not an error.
        event(
            "m.room.encrypted",
            ALICE,
            None,
            3_000,
            json!({"algorithm": "m.megolm.v1.aes-sha2"}),
        ),
        // Message mode, newer than the state event below.
        event(
            PROFILE_EVENT,
            ALICE,
            None,
            2_000,
            json!({"v": 1, "bio": "from a message", KEY_FIELD: ALICE}),
        ),
        event(
            PROFILE_EVENT,
            ALICE,
            Some(ALICE),
            1_000,
            json!({"v": 1, "bio": "from state"}),
        ),
    ]);

    let found = run(&server, async |client| {
        let room = options_rooms(&client, &[]).remove(0);
        scan_profile(&room, user_id!("@alice:mock")).await.unwrap()
    });

    let profile = profile::pick_newest_profile(&[found]).unwrap();
    assert_eq!(profile.bio.as_deref(), Some("from a message"));
    let filter = server.filters().pop().expect("history was asked for");
    assert_eq!(filter["types"], json!([PROFILE_EVENT, "m.room.encrypted"]));
    assert_eq!(filter["senders"], json!([ALICE]));
}

#[test]
fn rooms_in_message_mode_count_as_options_rooms() {
    let server = MockServer::start(RoomKind {
        unnamed: true,
        ..RoomKind::default()
    });
    let (plain, light) = run(&server, async |client| {
        (
            options_rooms(&client, &[]).len(),
            options_rooms(&client, &[ROOM.to_owned()]).len(),
        )
    });
    assert_eq!((plain, light), (0, 1));
}

#[test]
fn a_profile_written_for_somebody_else_is_ignored() {
    let server = MockServer::start(RoomKind::default());
    server.set_history(vec![event(
        PROFILE_EVENT,
        ALICE,
        None,
        1_000,
        json!({"v": 1, "bio": "forged", KEY_FIELD: ME}),
    )]);
    let found = run(&server, async |client| {
        let room = options_rooms(&client, &[]).remove(0);
        scan_profile(&room, user_id!("@me:mock")).await.unwrap()
    });
    assert!(found.is_none());
}

#[test]
fn badge_definitions_and_awards_fall_back_to_messages_together() {
    use crate::profile::badges::{BadgeEdit, prepare};
    let server = MockServer::start(RoomKind {
        forbid_state: true,
        ..RoomKind::default()
    });
    let plan = prepare(
        BadgeEdit::Create {
            name: "Wave".into(),
            emoji: "🌊".into(),
            color: String::new(),
        },
        ME,
        1000,
        1,
    )
    .unwrap();
    let key = plan.key.clone();
    let id = plan.id.clone();
    run(&server, async move |client| {
        let room = options_rooms(&client, &[]).remove(0);
        badges::write_badge(&client, &room, &plan).await.unwrap();
    });
    assert_eq!(
        server.writes(),
        [
            format!("PUT state/{BADGE_DEF_EVENT}/{id}"),
            format!("PUT send/{BADGE_DEF_EVENT}"),
            format!("PUT state/{BADGE_AWARD_EVENT}/{key}"),
            format!("PUT send/{BADGE_AWARD_EVENT}"),
        ]
    );
    assert_eq!(server.sent()[KEY_FIELD], key);
    assert_eq!(server.sent()["by"], ME);
}

#[test]
fn an_unencrypted_marked_room_gets_a_state_event() {
    let server = MockServer::start(RoomKind::default());
    write(&server);
    assert_eq!(server.writes(), [format!("PUT state/{PROFILE_EVENT}/{ME}")],);
}

#[test]
fn refused_state_writes_fall_back_to_a_message() {
    let server = MockServer::start(RoomKind {
        forbid_state: true,
        ..RoomKind::default()
    });
    write(&server);
    assert_eq!(
        server.writes(),
        [
            format!("PUT state/{PROFILE_EVENT}/{ME}"),
            format!("PUT send/{PROFILE_EVENT}"),
        ],
    );
    assert_eq!(server.sent()[KEY_FIELD], ME);
}

#[test]
fn a_room_without_the_marker_gets_a_message() {
    let server = MockServer::start(RoomKind {
        unmarked: true,
        ..RoomKind::default()
    });
    write(&server);
    assert_eq!(server.writes(), [format!("PUT send/{PROFILE_EVENT}")]);
}

#[test]
fn an_encrypted_room_gets_an_encrypted_message_and_no_state() {
    let server = MockServer::start(RoomKind {
        encrypted: true,
        ..RoomKind::default()
    });
    write(&server);
    assert_eq!(server.writes(), ["PUT send/m.room.encrypted"]);
    assert!(server.sent().get(KEY_FIELD).is_none(), "{}", server.sent());
}

#[test]
fn saving_a_name_and_removing_the_picture_touch_only_the_matrix_profile() {
    let server = MockServer::start(RoomKind::default());
    let outcome = run(&server, async |client| {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        let update = ProfileUpdate {
            display_name: Some("  New name ".into()),
            avatar: Some(AvatarUpdate::Remove),
            ..ProfileUpdate::default()
        };
        let outcome = core.save_own_profile(&client, ME, update).await.unwrap();
        // The core owns a runtime of its own, which must not be dropped here.
        crate::tasks::task::spawn_blocking(move || drop(core))
            .await
            .unwrap();
        outcome
    });
    assert_eq!(outcome.shared_rooms, 0);
    assert_eq!(
        server.writes(),
        [
            format!("PUT profile/{ME}/displayname"),
            format!("PUT profile/{ME}/avatar_url"),
        ],
    );
}

#[test]
fn both_pictures_are_uploaded_at_once() {
    let server = MockServer::start(RoomKind::default());
    let outcome = run_core(&server, async |core, client| {
        server.answer_together(2, |request| request.ends_with("/upload"));
        let picture = || ImageUpload {
            mime: "image/png".into(),
            data: vec![1, 2, 3],
        };
        let update = ProfileUpdate {
            display_name: Some("Ava".into()),
            avatar: Some(AvatarUpdate::Set(picture())),
            banner: Some(picture()),
            ..ProfileUpdate::default()
        };
        core.save_own_profile(&client, ME, update).await.unwrap()
    });
    assert!(!server.asked_alone());
    assert_eq!(outcome.shared_rooms, 1);
    assert_eq!(
        server.writes(),
        [
            format!("PUT profile/{ME}/displayname"),
            format!("PUT profile/{ME}/avatar_url"),
            format!("PUT state/{PROFILE_EVENT}/{ME}"),
        ],
    );
}

#[test]
fn the_account_data_and_the_options_room_are_written_at_once() {
    let server = MockServer::start(RoomKind::default());
    let outcome = run_core(&server, async |core, client| {
        server.answer_together(2, |request| {
            request.starts_with("PUT ")
                && (request.contains("/account_data/") || request.contains("/state/"))
        });
        let update = ProfileUpdate {
            diddy: Some(DiddyProfile {
                bio: Some("hi".into()),
                ..DiddyProfile::default()
            }),
            ..ProfileUpdate::default()
        };
        core.save_own_profile(&client, ME, update).await.unwrap()
    });
    assert!(!server.asked_alone());
    assert_eq!(outcome.shared_rooms, 1);
}

/// Reading it back takes several requests, and the user would watch a spinner.
#[test]
fn a_saved_profile_does_not_wait_until_it_is_read_back() {
    use crate::service::LoginRequest;
    use crate::service::oauth::tests::{MockServer, quit, wait};

    let server = MockServer::start();
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    wait(core.login(LoginRequest {
        homeserver: server.url.clone(),
        username: "alice".to_owned(),
        password: "secret".to_owned(),
    }))
    .unwrap();
    server.leave_unanswered(|request| request.starts_with("GET ") && request.contains("/profile/"));
    let started = Instant::now();
    wait(core.set_display_name("Ava".to_owned())).unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    quit(core);
}

#[test]
fn both_halves_of_the_own_profile_are_asked_for_at_once() {
    let server = MockServer::start(RoomKind::default());
    server.set_profile(Some(json!({"displayname": "Ava"})));
    server.set_history(vec![event(
        PROFILE_EVENT,
        ME,
        Some(ME),
        1_000,
        json!({"v": 1, "bio": "hi"}),
    )]);
    let profile = run_core(&server, async |core, client| {
        server.answer_together(2, |request| {
            request.contains("/profile/") || request.contains("/account_data/")
        });
        core.read_own_profile(&client, user_id!("@me:mock"))
            .await
            .unwrap()
    });
    assert!(!server.asked_alone());
    assert_eq!(profile.name(), "Ava");
    assert!(profile.matrix_loaded);
    assert_eq!(profile.diddy.unwrap().bio.as_deref(), Some("hi"));
}

#[tokio::test]
async fn at_once_fails_like_one_after_the_other() {
    use crate::tasks::task::yield_now;
    use std::future::{pending, ready};

    let no = |what: &'static str| ready(Err::<(), _>(anyhow::anyhow!(what)));

    // The second never ends.
    let err = at_once(no("first"), pending::<Result<()>>()).await;
    assert_eq!(err.unwrap_err().to_string(), "first");

    // The second fails right away, the first carries on.
    let done = std::cell::Cell::new(false);
    let first = async {
        yield_now().await;
        done.set(true);
        anyhow::Ok(())
    };
    let err = at_once(first, no("second")).await;
    assert_eq!(err.unwrap_err().to_string(), "second");
    assert!(done.get());

    // Both fail, the second one sooner.
    let first = async {
        yield_now().await;
        no("first").await
    };
    let err = at_once(first, no("second")).await;
    assert_eq!(err.unwrap_err().to_string(), "first");

    let both = at_once(ready(anyhow::Ok(1)), ready(anyhow::Ok(2))).await;
    assert_eq!(both.unwrap(), (1, 2));
}

#[test]
fn the_user_keeps_their_name_until_the_server_answers() {
    let server = MockServer::start(RoomKind::default());
    let named = |name: &str| Some(json!({"displayname": name, "avatar_url": "mxc://mock/a"}));
    run(&server, async |client| {
        let shown = Mutex::new(Vec::new());
        let load = async |user: &UserId| {
            let profile = name_and_picture(&client, user, |preview| {
                shown.lock().unwrap().push(preview.name().to_owned());
            })
            .await;
            let previews = std::mem::take(&mut *shown.lock().unwrap());
            (previews, profile)
        };
        let me = user_id!("@me:mock");

        // The first start: nothing is known before the answer.
        server.set_profile(named("Ava"));
        assert_eq!(load(me).await.0, ["Ava"]);
        // Renamed on another device.
        server.set_profile(named("Ava B."));
        assert_eq!(load(me).await.0, ["Ava", "Ava B."]);

        server.set_profile(None);
        let (previews, profile) = load(me).await;
        assert_eq!(previews, ["Ava B."]);
        assert_eq!(profile.name(), "Ava B.");
        assert_eq!(profile.avatar_url.as_deref(), Some("mxc://mock/a"));

        // Only the own profile is kept.
        let (previews, profile) = load(user_id!("@alice:mock")).await;
        assert!(previews.is_empty());
        assert!(!profile.matrix_loaded);

        // A name that was taken back does not come back.
        server.set_profile(Some(json!({})));
        load(me).await;
        server.set_profile(None);
        assert_eq!(load(me).await.1.name(), "me");
    });
}

#[test]
fn a_profile_on_its_way_arrives_although_nobody_looks() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    let profiles = &core.inner.profiles;
    let ticket = profiles.begin(ME, false).unwrap();
    core.release_memory();
    assert!(profiles.end(ME, ticket));
}

#[test]
fn a_new_options_room_is_private_marked_and_tagged() {
    let request = options_room_request("  ").unwrap();
    assert_eq!(request.name.as_deref(), Some(OPTIONS_ROOM_NAME));
    assert!(profile::is_options_room(None, request.topic.as_deref()));
    assert_eq!(request.visibility, Visibility::Private);
    let marker: Value = request.initial_state[0].deserialize_as_unchecked().unwrap();
    assert_eq!(marker["type"], OPTIONS_MARKER_EVENT);
    let levels: Value = request
        .power_level_content_override
        .unwrap()
        .deserialize_as_unchecked()
        .unwrap();
    assert_eq!(levels["events"][PROFILE_EVENT], 0);
    assert_eq!(levels["events"][BADGE_AWARD_EVENT], 100);
    assert!(levels.get("users").is_none(), "room version 12 refuses it");
    assert_eq!(
        options_room_request("Profiles").unwrap().name.as_deref(),
        Some("Profiles")
    );
}

// ---- helpers -----------------------------------------------------------------

/// Writes a small profile of `@me:mock` into the options room.
fn write(server: &MockServer) {
    run(server, async |client| {
        let room = options_rooms(&client, &[]).remove(0);
        write_to_room(&client, &room, ME, &json!({"v": 1, "bio": "hi"}))
            .await
            .unwrap();
    });
}

#[test]
fn local_display_names_match_the_sdk_even_after_a_name_is_cleared() {
    use matrix_sdk::ruma::{events::room::member::SyncRoomMemberEvent, room_id};
    use matrix_sdk_base::store::StateChanges;

    let server = MockServer::start(RoomKind::default());
    run(&server, async |client| {
        let room = client.get_room(room_id!("!options:mock")).unwrap();
        let user = user_id!("@bob:mock");
        let store = client.state_store();
        let mut changes = StateChanges::default();
        let mut joined = member(user.as_str());
        joined["content"]["displayname"] = json!("Original");
        let raw: Raw<matrix_sdk::ruma::events::AnySyncStateEvent> =
            Raw::from_json_string(joined.to_string()).unwrap();
        changes.add_state_event(room.room_id(), raw.deserialize().unwrap(), raw);
        store.save_changes(&changes).await.unwrap();

        for expected in [Some("Original"), Some("New"), None] {
            if expected != Some("Original") {
                let mut profile = member(user.as_str());
                profile["content"]["displayname"] = json!(expected);
                let profile: SyncRoomMemberEvent = serde_json::from_value(profile).unwrap();
                let mut changes = StateChanges::default();
                changes
                    .profiles
                    .entry(room.room_id().to_owned())
                    .or_default()
                    .insert(user.to_owned(), profile.into());
                store.save_changes(&changes).await.unwrap();
            }
            let sdk = room.get_member_no_sync(user).await.unwrap().unwrap();
            assert_eq!(sdk.display_name(), expected);
            assert_eq!(
                crate::room_state::member_display_name(&room, user)
                    .await
                    .as_deref(),
                expected
            );
        }
    });
}

/// [`run`] with a core. It owns a runtime of its own, which must not be dropped
/// inside another one.
fn run_core<T>(server: &MockServer, test: impl AsyncFnOnce(&Core, Client) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
    run(server, async |client| test(&core, client).await)
}

/// Signs a client in at the mock, syncs the options room and runs `test`.
#[allow(clippy::disallowed_methods)]
fn run<T>(server: &MockServer, test: impl AsyncFnOnce(Client) -> T) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            crate::tasks::time::timeout(Duration::from_secs(5 * 60), async {
                crate::call::install_tls_provider();
                let client = Client::builder()
                    .homeserver_url(&server.url)
                    .server_versions([MatrixVersion::V1_11])
                    .build()
                    .await
                    .unwrap();
                client
                    .restore_session(MatrixSession {
                        meta: SessionMeta {
                            user_id: user_id!("@me:mock").to_owned(),
                            device_id: device_id!("DEVICE").to_owned(),
                        },
                        tokens: SessionTokens {
                            access_token: "token".into(),
                            refresh_token: None,
                        },
                    })
                    .await
                    .unwrap();
                client.sync_once(SyncSettings::default()).await.unwrap();
                test(client).await
            })
            .await
            .expect("the test did not finish")
        })
}

fn event(kind: &str, sender: &str, state_key: Option<&str>, ts: u64, content: Value) -> Value {
    let mut event = json!({
        "type": kind,
        "sender": sender,
        "event_id": format!("$event{ts}"),
        "room_id": ROOM,
        "origin_server_ts": ts,
        "content": content,
    });
    if let Some(key) = state_key {
        event["state_key"] = json!(key);
    }
    event
}

// ---- the mock server ---------------------------------------------------------

/// What kind of options room the mock has. The default is unencrypted and
/// marked, and lets members write their state.
#[derive(Clone, Copy, Default)]
struct RoomKind {
    encrypted: bool,
    unmarked: bool,
    forbid_state: bool,
    /// Neither named nor tagged like an options room.
    unnamed: bool,
}

#[derive(Default)]
struct ServerState {
    /// Newest first, as `/messages?dir=b` answers.
    history: Vec<Value>,
    filters: Vec<Value>,
    writes: Vec<String>,
    sent: Value,
    /// Everybody's Matrix profile; it is refused without one.
    profile: Option<Value>,
    /// The requests since [`MockServer::answer_together`], as `GET /path`.
    asked: Vec<String>,
    together: Option<(usize, fn(&str) -> bool)>,
    asked_alone: bool,
}

impl ServerState {
    fn waits_for_another(&self, request: &str) -> bool {
        self.together.is_some_and(|(count, picked)| {
            let asked = self.asked.iter().filter(|request| picked(request));
            picked(request) && asked.count() < count
        })
    }
}

struct MockServer {
    url: String,
    state: Arc<Mutex<ServerState>>,
}

impl MockServer {
    fn start(kind: RoomKind) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(ServerState::default()));
        let shared = state.clone();
        // Runs until the test process exits.
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let state = shared.clone();
                std::thread::spawn(move || serve(stream, kind, &state));
            }
        });
        Self { url, state }
    }

    fn set_history(&self, history: Vec<Value>) {
        self.state.lock().unwrap().history = history;
    }

    fn filters(&self) -> Vec<Value> {
        self.state.lock().unwrap().filters.clone()
    }

    fn set_profile(&self, profile: Option<Value>) {
        self.state.lock().unwrap().profile = profile;
    }

    /// The requests that `picked` picks are only answered once there are `count`
    /// of them. Whoever waits for one before asking the next gets a refusal.
    fn answer_together(&self, count: usize, picked: fn(&str) -> bool) {
        let mut state = self.state.lock().unwrap();
        state.asked.clear();
        state.together = Some((count, picked));
    }

    /// Whether one of those waited in vain.
    fn asked_alone(&self) -> bool {
        self.state.lock().unwrap().asked_alone
    }

    /// Changing requests about the profile, without the transaction ids.
    fn writes(&self) -> Vec<String> {
        self.state.lock().unwrap().writes.clone()
    }

    /// The content of the last message sent.
    fn sent(&self) -> Value {
        self.state.lock().unwrap().sent.clone()
    }
}

fn serve(stream: TcpStream, kind: RoomKind, state: &Mutex<ServerState>) -> Option<()> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line).ok()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_owned();
    let target = matrix_sdk::reqwest::Url::parse(&format!("http://mock{}", parts.next()?)).ok()?;
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse().ok()?;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let body = serde_json::from_slice(&body).unwrap_or(Value::Null);

    let request = format!("{method} {}", target.path());
    state.lock().unwrap().asked.push(request.clone());
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut alone = state.lock().unwrap().waits_for_another(&request);
    while alone && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
        alone = state.lock().unwrap().waits_for_another(&request);
    }

    let (status, response) = if alone {
        state.lock().unwrap().asked_alone = true;
        let error = json!({"errcode": "M_FORBIDDEN", "error": "asked alone"});
        ("403 Forbidden", error)
    } else {
        answer(&method, &target, body, kind, state)
    };
    let response = response.to_string();
    write!(
        reader.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
    .ok()
}

fn answer(
    method: &str,
    target: &matrix_sdk::reqwest::Url,
    body: Value,
    kind: RoomKind,
    state: &Mutex<ServerState>,
) -> (&'static str, Value) {
    let ok = |value| ("200 OK", value);
    let not_found = || {
        (
            "404 Not Found",
            json!({"errcode": "M_NOT_FOUND", "error": "not found"}),
        )
    };
    let path = percent_decode(target.path());
    let mut state = state.lock().unwrap();
    if path.ends_with("/sync") {
        return ok(sync_response(kind));
    }
    if path.ends_with("/messages") {
        let filter = target
            .query_pairs()
            .find(|(name, _)| name == "filter")
            .map(|(_, value)| serde_json::from_str(&value).unwrap_or(Value::Null))
            .unwrap_or_default();
        state.filters.push(filter);
        return ok(json!({"start": "start", "chunk": state.history}));
    }
    if path.ends_with("/members") {
        return ok(json!({"chunk": [member(ME), member(ALICE)]}));
    }
    if path.ends_with("/keys/upload") {
        return ok(json!({"one_time_key_counts": {}}));
    }
    // Naming the users, with no devices: the SDK waits five seconds for one
    // whose keys an answer leaves out.
    if path.ends_with("/keys/query") {
        return ok(json!({"device_keys": {(ME): {}, (ALICE): {}}}));
    }
    if path.ends_with("/keys/claim") {
        return ok(json!({}));
    }
    if let Some((_, rest)) = path.split_once(&format!("/rooms/{ROOM}/")) {
        if let Some(event) = rest.strip_prefix("state/") {
            let (event_type, key) = event.split_once('/').unwrap_or((event, ""));
            if method == "PUT" {
                state.writes.push(format!("PUT state/{event_type}/{key}"));
                return if kind.forbid_state {
                    (
                        "403 Forbidden",
                        json!({"errcode": "M_FORBIDDEN", "error": "no"}),
                    )
                } else {
                    ok(json!({"event_id": "$state"}))
                };
            }
            return match event_type {
                "m.room.encryption" if kind.encrypted => {
                    ok(json!({"algorithm": "m.megolm.v1.aes-sha2"}))
                }
                OPTIONS_MARKER_EVENT if !kind.unmarked => ok(json!({"v": 1})),
                _ => not_found(),
            };
        }
        if let Some(send) = rest.strip_prefix("send/") {
            let event_type = send.split('/').next().unwrap_or_default();
            state.writes.push(format!("PUT send/{event_type}"));
            state.sent = body;
            return ok(json!({"event_id": "$sent"}));
        }
    }
    if let Some((_, field)) = path.split_once("/profile/") {
        if method != "GET" {
            state.writes.push(format!("{method} profile/{field}"));
            return ok(json!({}));
        }
        return match &state.profile {
            Some(profile) => ok(profile.clone()),
            None => (
                "403 Forbidden",
                json!({"errcode": "M_FORBIDDEN", "error": "no"}),
            ),
        };
    }
    if path.ends_with("/upload") {
        return ok(json!({"content_uri": "mxc://mock/new"}));
    }
    if path.contains("/account_data/") && method == "GET" {
        return not_found();
    }
    ok(json!({}))
}

/// Matrix paths carry `!`, `@` and `:`, which may arrive percent-encoded.
fn percent_decode(path: &str) -> String {
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%'
            && let (Some(high), Some(low)) = (bytes.next(), bytes.next())
            && let Ok(decoded) = u8::from_str_radix(&String::from_utf8_lossy(&[high, low]), 16)
        {
            out.push(decoded);
            continue;
        }
        out.push(byte);
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn member(user: &str) -> Value {
    event(
        "m.room.member",
        user,
        Some(user),
        10,
        json!({"membership": "join"}),
    )
}

fn sync_response(kind: RoomKind) -> Value {
    let mut state = vec![
        event(
            "m.room.create",
            ME,
            Some(""),
            1,
            json!({"creator": ME, "room_version": "10"}),
        ),
        member(ME),
        member(ALICE),
    ];
    if !kind.unnamed {
        state.push(event(
            "m.room.name",
            ME,
            Some(""),
            2,
            json!({"name": OPTIONS_ROOM_NAME}),
        ));
    }
    if kind.encrypted {
        state.push(event(
            "m.room.encryption",
            ME,
            Some(""),
            3,
            json!({"algorithm": "m.megolm.v1.aes-sha2"}),
        ));
    }
    json!({
        "next_batch": "next",
        "rooms": {"join": {ROOM: {
            "state": {"events": state},
            "timeline": {"events": [], "limited": false},
        }}},
    })
}

#[test]
fn only_an_answer_about_the_person_counts_as_a_refusal() {
    assert!(tells_no_presence(Some(&ErrorKind::Forbidden)));
    assert!(tells_no_presence(Some(&ErrorKind::NotFound)));
    // Signed out, or the server was not reached.
    assert!(!tells_no_presence(Some(&ErrorKind::MissingToken)));
    assert!(!tells_no_presence(None));
}
