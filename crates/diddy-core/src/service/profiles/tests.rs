//! The profile I/O against a mock homeserver on the loopback interface: what
//! the history scan asks for and picks, how a profile is written into the
//! different kinds of options rooms, and what a save sends.
//!
//! Decrypting is the SDK's job and not covered: here an event that cannot be
//! decrypted only has to be skipped.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::config::SyncSettings;
use matrix_sdk::ruma::api::MatrixVersion;
use matrix_sdk::ruma::{device_id, user_id};
use matrix_sdk::test_utils::wiremock::{
    Mock, MockServer, Request, ResponseTemplate, matchers::any,
};
use matrix_sdk::{SessionMeta, SessionTokens};

use super::*;
use crate::AppPaths;

const ROOM: &str = "!options:mock";
const ME: &str = "@me:mock";
const ALICE: &str = "@alice:mock";

#[test]
fn the_scan_asks_for_one_sender_and_takes_the_newest_profile() {
    let server = Profiles::new(RoomKind::default());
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
    let server = Profiles::new(RoomKind {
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
    let server = Profiles::new(RoomKind::default());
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
    let server = Profiles::new(RoomKind {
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
    let server = Profiles::new(RoomKind::default());
    write(&server);
    assert_eq!(server.writes(), [format!("PUT state/{PROFILE_EVENT}/{ME}")],);
}

#[test]
fn refused_state_writes_fall_back_to_a_message() {
    let server = Profiles::new(RoomKind {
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
    let server = Profiles::new(RoomKind {
        unmarked: true,
        ..RoomKind::default()
    });
    write(&server);
    assert_eq!(server.writes(), [format!("PUT send/{PROFILE_EVENT}")]);
}

#[test]
fn an_encrypted_room_gets_an_encrypted_message_and_no_state() {
    let server = Profiles::new(RoomKind {
        encrypted: true,
        ..RoomKind::default()
    });
    write(&server);
    assert_eq!(server.writes(), ["PUT send/m.room.encrypted"]);
    assert!(server.sent().get(KEY_FIELD).is_none(), "{}", server.sent());
}

#[test]
fn saving_a_name_and_removing_the_picture_touch_only_the_matrix_profile() {
    let server = Profiles::new(RoomKind::default());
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
fn the_user_keeps_their_name_until_the_server_answers() {
    let server = Profiles::new(RoomKind::default());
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

#[tokio::test(flavor = "multi_thread")]
async fn opening_a_card_skips_the_queue_and_supersedes_its_waiting_row() {
    use crate::service::test_homeserver::{BOT, Homeserver, sign_in};

    let (homeserver, server, _dir, core, events) = Homeserver::start("!room:x.org").await;
    sign_in(&homeserver, &core, &server, &events).await;
    let profiles = &core.inner.profiles;
    // Occupy both stages as a long list would, without relying on network timing.
    let rows = &profiles.rows;
    let matrix = rows
        .matrix
        .try_acquire_many(rows.matrix.available_permits() as u32)
        .unwrap();
    let extra = rows
        .extra
        .try_acquire_many(rows.extra.available_permits() as u32)
        .unwrap();
    let ticket = profiles.begin(BOT, false).unwrap();
    let mut row = std::pin::pin!(core.load_profile(BOT, ticket, rows));
    assert!(futures_util::poll!(&mut row).is_pending());

    crate::tasks::time::timeout(
        Duration::from_secs(30),
        core.request_profile(BOT.to_owned(), true),
    )
    .await
    .expect("the card waited for a row")
    .unwrap();
    assert!(profiles.fresh(BOT).is_some());
    drop((matrix, extra));
    // The superseded row must stop before asking the server a second time.
    assert_eq!(
        row.await.unwrap_err().to_string(),
        "superseded profile request"
    );
    let requests = server.received_requests().await.unwrap();
    let profiles_asked = requests
        .iter()
        .filter(|r| r.url.path().contains("/profile/") && r.url.path().contains("bot"))
        .count();
    assert_eq!(profiles_asked, 1);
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
fn write(server: &Profiles) {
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

    let server = Profiles::new(RoomKind::default());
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

/// Signs a client in at the mock, syncs the options room and runs `test`.
#[allow(clippy::disallowed_methods)]
fn run<T>(server: &Profiles, test: impl AsyncFnOnce(Client) -> T) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            crate::tasks::time::timeout(Duration::from_secs(5 * 60), async {
                crate::call::install_tls_provider();
                let mock = server.start().await;
                let client = Client::builder()
                    .homeserver_url(mock.uri())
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
}

struct Profiles {
    kind: RoomKind,
    state: Arc<Mutex<ServerState>>,
}

impl Profiles {
    fn new(kind: RoomKind) -> Self {
        Self {
            kind,
            state: Default::default(),
        }
    }

    async fn start(&self) -> MockServer {
        let server = MockServer::start().await;
        let state = self.state.clone();
        let kind = self.kind;
        Mock::given(any())
            .respond_with(move |request: &Request| {
                let body = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let (status, response) =
                    answer(request.method.as_str(), &request.url, body, kind, &state);
                ResponseTemplate::new(status).set_body_json(response)
            })
            .mount(&server)
            .await;
        server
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

    /// Changing requests about the profile, without the transaction ids.
    fn writes(&self) -> Vec<String> {
        self.state.lock().unwrap().writes.clone()
    }

    /// The content of the last message sent.
    fn sent(&self) -> Value {
        self.state.lock().unwrap().sent.clone()
    }
}

fn answer(
    method: &str,
    target: &matrix_sdk::reqwest::Url,
    body: Value,
    kind: RoomKind,
    state: &Mutex<ServerState>,
) -> (u16, Value) {
    let ok = |value| (200, value);
    let not_found = || (404, json!({"errcode": "M_NOT_FOUND", "error": "not found"}));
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
                    (403, json!({"errcode": "M_FORBIDDEN", "error": "no"}))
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
            None => (403, json!({"errcode": "M_FORBIDDEN", "error": "no"})),
        };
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

#[test]
fn the_own_profile_is_asked_for_less_and_less_often() {
    let waits: Vec<u64> = (0..8).map(|t| own_profile_wait(t).as_secs()).collect();
    assert_eq!(waits, [5, 10, 20, 40, 80, 160, 300, 300]);
    assert_eq!(own_profile_wait(u32::MAX).as_secs(), 300);
}

/// #1302: the request on signing in fails, and the account panel got the
/// picture only after a restart.
#[tokio::test(flavor = "multi_thread")]
async fn a_picture_the_server_could_not_tell_is_asked_for_again() {
    use crate::service::test_homeserver::{ALICE, Homeserver, login_request};

    let (homeserver, server, _dir, core, events) = Homeserver::start("!room:x.org").await;
    {
        let mut rooms = homeserver.lock();
        rooms.profile = Some(json!({"avatar_url": "mxc://x.org/alice"}));
        rooms.profiles_fail = true;
    }
    core.login(login_request(server.uri())).await.unwrap();
    let answer = |event| match event {
        CoreEvent::Profile {
            user_id,
            profile,
            preview: false,
        } if user_id == ALICE => Some(profile),
        _ => None,
    };
    // What the UI does on signing in.
    core.request_profile(ALICE.to_owned(), false).await.unwrap();
    let first = events.wait("the first answer", answer).await;
    assert_eq!(first.avatar_url, None);

    homeserver.lock().profiles_fail = false;
    let again = events.wait("another answer", answer).await;
    assert_eq!(again.avatar_url.as_deref(), Some("mxc://x.org/alice"));
}
