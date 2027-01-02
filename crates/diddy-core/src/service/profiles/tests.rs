//! The profile I/O against a mock homeserver on the loopback interface: what a
//! save sends, what becomes public, and whose badges count.

use std::collections::BTreeMap;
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

use matrix_sdk::ruma::serde::Raw;
use serde_json::json;

use super::*;
use crate::AppPaths;
use crate::profile::BADGES_FIELD;
use crate::profile::badges::{BADGE_GIVEN_EVENT, BadgeEdit, prepare};
use crate::profile::contacts::Circle;
use crate::profile::sharing::Audience;

const ROOM: &str = "!room:mock";
const ME: &str = "@me:mock";
const ALICE: &str = "@alice:mock";
/// Shares no room with me.
const EVE: &str = "@eve:mock";

/// The Diddy profile with `bio`, as it is stored.
fn bio(bio: &str) -> DiddyProfile {
    DiddyProfile {
        bio: Some(bio.to_owned()),
        ..DiddyProfile::default()
    }
}

fn saving(diddy: DiddyProfile) -> ProfileUpdate {
    ProfileUpdate {
        diddy: Some(diddy),
        ..ProfileUpdate::default()
    }
}

/// `edit` as `user` makes it, on top of the account data `sharing`.
fn with_badge(sharing: &Value, edit: BadgeEdit, user: &str, now: u64) -> Value {
    let write = prepare(edit, user, now, 1).unwrap();
    write.put_into(sharing).unwrap().unwrap()
}

fn give(id: &str, recipient: &str) -> BadgeEdit {
    BadgeEdit::Give {
        id: id.into(),
        recipient: recipient.into(),
    }
}

#[test]
fn a_saved_profile_is_kept_in_the_account_and_public() {
    let server = Profiles::default();
    let shared = with_core(&server, async |core, client| {
        let shared = core.save_own_profile(client, saving(bio("hi"))).await;
        // Nothing new, nothing to write.
        let again = core.save_own_profile(client, saving(bio("hi"))).await;
        assert_eq!(again.unwrap(), Some(Shared::Everyone));
        shared.unwrap()
    });
    assert_eq!(shared, Some(Shared::Everyone));
    assert_eq!(
        server.writes(),
        [
            format!("PUT account_data/{OWN_PROFILE_EVENT}"),
            format!("PUT profile/{ME}/{PROFILE_FIELD}"),
        ]
    );
    let public = json!({ "v": 1, "bio": "hi" });
    assert_eq!(server.account(OWN_PROFILE_EVENT)["profile"], public);
    assert_eq!(server.field(ME, PROFILE_FIELD), Some(public));
}

#[test]
fn saving_keeps_what_another_device_changed_meanwhile() {
    let server = Profiles::default();
    let elsewhere = json!({ "v": 1, "bio": "hi", "interests": ["tea"] });
    server.set_account(OWN_PROFILE_EVENT, json!({ "profile": elsewhere }));
    with_core(&server, async |core, client| {
        // Opened before the interests were added.
        let update = ProfileUpdate {
            diddy_before: Some(bio("hi")),
            ..saving(bio("new"))
        };
        core.save_own_profile(client, update).await.unwrap();
    });
    let both = json!({ "v": 1, "bio": "new", "interests": ["tea"] });
    assert_eq!(server.account(OWN_PROFILE_EVENT)["profile"], both);
    assert_eq!(server.field(ME, PROFILE_FIELD), Some(both));
}

#[test]
fn nobody_takes_the_profile_back_and_everyone_shows_it_again() {
    let server = Profiles::default();
    server.set_account(OWN_PROFILE_EVENT, json!({ "profile": bio("hi").to_json() }));
    let choose = async |core: &Core, client: &Client, audience: Audience| {
        core.change_account_list(client, SHARING_EVENT, move |sharing| {
            Ok(audience.put_into(sharing))
        })
        .await
        .unwrap();
        core.publish_own_profile(client).await.unwrap()
    };
    with_core(&server, async |core, client| {
        // As on signing in with a profile from before there were fields.
        assert_eq!(
            core.publish_own_profile(client).await.unwrap(),
            Shared::Everyone
        );
        assert!(server.field(ME, PROFILE_FIELD).is_some());

        let shared = choose(core, client, Audience::Nobody).await;
        assert_eq!(shared, Shared::Nobody);
        assert_eq!(server.field(ME, PROFILE_FIELD), None);
        // Saving and the status do not make it public again.
        let saved = core.save_own_profile(client, saving(bio("new"))).await;
        assert_eq!(saved.unwrap(), Some(Shared::Nobody));
        assert_eq!(server.field(ME, PROFILE_FIELD), None);

        choose(core, client, Audience::Everyone).await;
        let public = server.field(ME, PROFILE_FIELD).unwrap();
        assert_eq!(public["bio"], "new");
    });
}

#[test]
fn a_profile_for_contacts_opens_only_with_the_key() {
    let server = Profiles::default();
    server.set_account(SHARING_EVENT, json!({ "audience": "contacts" }));
    // Eve is in no room of mine that has been synced, so she may be one.
    server.set_account(
        "m.direct",
        json!({ ALICE: [ROOM], EVE: ["!elsewhere:mock"] }),
    );
    let me = user_id!("@me:mock");
    with_core(&server, async |core, client| {
        let saved = core.save_own_profile(client, saving(bio("hi"))).await;
        assert_eq!(saved.unwrap(), Some(Shared::Contacts));
        // As others see it.
        let closed = ask_for_profile(client, me).await.unwrap();
        assert_eq!(closed.diddy, None);
        assert!(closed.missing_key.is_some());

        let circle = Circle::of(&server.account(SHARING_EVENT)).unwrap();
        let mut keys = KnownKeys::default();
        keys.add(ME, circle.key);
        let store = client.state_store();
        let bytes = keys.to_json().to_string().into_bytes();
        let kept = store.set_custom_value_no_read(b"app.diddy.profile_keys", bytes);
        kept.await.unwrap();
        let open = ask_for_profile(client, me).await.unwrap();
        assert_eq!(open.diddy.unwrap().bio.as_deref(), Some("hi"));
        assert_eq!(open.missing_key, None);
    });
    let public = server.field(ME, PROFILE_FIELD).unwrap();
    assert!(!public.to_string().contains("bio"));
    let members = &server.account(SHARING_EVENT)["contacts"]["members"];
    assert_eq!(*members, json!([ALICE]));
}

#[test]
fn nothing_becomes_public_while_the_choice_is_unknown() {
    let server = Profiles::default();
    server.state.lock().unwrap().refused = Some(SHARING_EVENT);
    with_core(&server, async |core, client| {
        let saved = core.save_own_profile(client, saving(bio("hi"))).await;
        assert!(saved.is_err());
    });
    assert_eq!(server.field(ME, PROFILE_FIELD), None);
    // It is not lost.
    assert_eq!(server.account(OWN_PROFILE_EVENT)["profile"]["bio"], "hi");
}

#[test]
fn a_server_without_profile_fields_gets_only_the_account_data() {
    for server in [
        Profiles {
            version: MatrixVersion::V1_11,
            ..Profiles::default()
        },
        Profiles {
            forbids_fields: true,
            ..Profiles::default()
        },
    ] {
        let shared = with_core(&server, async |core, client| {
            let saved = core.save_own_profile(client, saving(bio("hi"))).await;
            saved.unwrap()
        });
        assert_eq!(shared, Some(Shared::Unsupported));
        assert_eq!(
            server.writes(),
            [format!("PUT account_data/{OWN_PROFILE_EVENT}")]
        );
    }
}

#[test]
fn somebody_elses_card_needs_one_request_and_the_givers_of_badges() {
    let server = Profiles::default();
    let eves = with_badge(&Value::Null, give("g.star", ALICE), EVE, 5);
    server.set_field(EVE, BADGES_FIELD, own_badges(&eves).to_json());
    server.set_field(ALICE, "displayname", json!("Alice"));
    server.set_field(ALICE, PROFILE_FIELD, bio("hello").to_json());
    server.set_field(
        ALICE,
        BADGES_FIELD,
        json!({ "held": [
            { "id": "g.fire" }, { "id": "g.star", "by": EVE }, { "id": "g.crown", "by": ME },
        ] }),
    );
    with_core(&server, async |core, client| {
        let (mut profile, field, _) =
            name_and_picture(client, user_id!("@alice:mock"), |_| {}).await;
        assert_eq!(profile.name(), "Alice");
        let diddy = profile.diddy.as_ref().unwrap();
        assert_eq!(diddy.bio.as_deref(), Some("hello"));
        for _ in 0..2 {
            profile.badges = core.confirmed_badges(client, &profile, &field).await;
            // I never gave her the crown.
            let badges = profile.badges.iter();
            let badges: Vec<_> = badges
                .map(|badge| (badge.id.as_str(), badge.given_by.as_deref()))
                .collect();
            assert_eq!(badges, [("g.fire", None), ("g.star", Some(EVE))]);
        }
    });
    let mut asked = server.state.lock().unwrap().profiles_asked.clone();
    asked.sort();
    assert_eq!(asked, [ALICE, EVE, ME]);
}

#[test]
fn a_badge_is_taken_from_people_one_shares_a_room_with() {
    let server = Profiles::default();
    with_core(&server, async |core, client| {
        for giver in [user_id!("@eve:mock"), user_id!("@alice:mock")] {
            let theirs = with_badge(&Value::Null, give("g.star", ME), giver.as_str(), 5);
            let theirs = Arc::new(own_badges(&theirs));
            let taken = core.take_badges(client, user_id!("@me:mock").into(), giver.into(), theirs);
            // Reading the own profile again needs a signed-in core.
            taken.await.ok();
        }
    });
    let held = json!({ "v": 1, "held": [{ "id": "g.star", "by": ALICE }] });
    assert_eq!(server.account(SHARING_EVENT)["badges"], held);
    assert_eq!(server.field(ME, BADGES_FIELD), Some(held));
}

#[test]
fn whoever_gets_a_badge_is_told_on_all_devices() {
    let server = Profiles::default();
    with_core(&server, async |_, client| {
        badges::tell(client, user_id!("@alice:mock")).await.unwrap();
    });
    assert_eq!(
        server.writes(),
        [format!("PUT sendToDevice/{BADGE_GIVEN_EVENT}")]
    );
    let sent = server.state.lock().unwrap().sent.clone();
    assert_eq!(sent["messages"], json!({ ALICE: { "*": {} } }));
}

#[test]
fn saving_a_name_and_removing_the_picture_touch_only_the_matrix_profile() {
    let server = Profiles::default();
    let shared = with_core(&server, async |core, client| {
        let update = ProfileUpdate {
            display_name: Some("  New name ".into()),
            avatar: Some(AvatarUpdate::Remove),
            ..ProfileUpdate::default()
        };
        core.save_own_profile(client, update).await.unwrap()
    });
    assert_eq!(shared, None);
    assert_eq!(
        server.writes(),
        [
            format!("PUT profile/{ME}/displayname"),
            format!("DELETE profile/{ME}/avatar_url"),
        ],
    );
}

#[test]
fn the_user_keeps_their_name_until_the_server_answers() {
    let server = Profiles::default();
    let named = |name: &str| Some(json!({"displayname": name, "avatar_url": "mxc://mock/a"}));
    run(&server, async |client| {
        let shown = Mutex::new(Vec::new());
        let load = async |user: &UserId| {
            let (profile, ..) = name_and_picture(&client, user, |preview| {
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

// ---- helpers -----------------------------------------------------------------

#[test]
fn local_display_names_match_the_sdk_even_after_a_name_is_cleared() {
    use matrix_sdk::ruma::{events::room::member::SyncRoomMemberEvent, room_id};
    use matrix_sdk_base::store::StateChanges;

    let server = Profiles::default();
    run(&server, async |client| {
        let room = client.get_room(room_id!("!room:mock")).unwrap();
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

/// [`run`] with a core that is not signed in itself.
fn with_core<T>(server: &Profiles, test: impl AsyncFnOnce(&Core, &Client) -> T) -> T {
    run(server, async |client| {
        let dir = tempfile::tempdir().unwrap();
        let (core, _events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        let result = test(&core, &client).await;
        // The core owns a runtime of its own, which must not be dropped here.
        crate::tasks::task::spawn_blocking(move || drop(core))
            .await
            .unwrap();
        result
    })
}

/// Signs a client in at the mock, syncs the room and runs `test`.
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
                    .server_versions([server.version])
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

#[derive(Default)]
struct ServerState {
    /// The global profiles, by person and field.
    fields: BTreeMap<String, BTreeMap<String, Value>>,
    account: BTreeMap<String, Value>,
    /// The account data that cannot be read.
    refused: Option<&'static str>,
    /// Changing requests, without the transaction ids.
    writes: Vec<String>,
    /// The body of the last to-device message.
    sent: Value,
    /// Whose profiles somebody wanted.
    profiles_asked: Vec<String>,
    /// Answers no request for a profile.
    profiles_fail: bool,
}

struct Profiles {
    version: MatrixVersion,
    /// The server has profile fields, but does not let us write ours.
    forbids_fields: bool,
    state: Arc<Mutex<ServerState>>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            version: MatrixVersion::V1_16,
            forbids_fields: false,
            state: Default::default(),
        }
    }
}

impl Profiles {
    async fn start(&self) -> MockServer {
        let server = MockServer::start().await;
        let state = self.state.clone();
        // A server from before there were fields does not mention them.
        let capabilities = match self.version {
            MatrixVersion::V1_16 => {
                json!({ "m.profile_fields": { "enabled": !self.forbids_fields } })
            }
            _ => json!({}),
        };
        Mock::given(any())
            .respond_with(move |request: &Request| {
                let body = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let path = percent_decode(request.url.path());
                let (status, response) = if path.ends_with("/capabilities") {
                    (200, json!({ "capabilities": capabilities }))
                } else {
                    answer(request.method.as_str(), &path, body, &state)
                };
                ResponseTemplate::new(status).set_body_json(response)
            })
            .mount(&server)
            .await;
        server
    }

    /// My Matrix profile; it is refused without one.
    fn set_profile(&self, profile: Option<Value>) {
        let mut state = self.state.lock().unwrap();
        state.profiles_fail = profile.is_none();
        let fields = profile.map(|profile| serde_json::from_value(profile).unwrap());
        state.fields.insert(ME.into(), fields.unwrap_or_default());
    }

    fn set_field(&self, user: &str, field: &str, value: Value) {
        let mut state = self.state.lock().unwrap();
        let fields = state.fields.entry(user.into()).or_default();
        fields.insert(field.into(), value);
    }

    fn field(&self, user: &str, field: &str) -> Option<Value> {
        let state = self.state.lock().unwrap();
        state.fields.get(user)?.get(field).cloned()
    }

    fn set_account(&self, kind: &str, content: Value) {
        self.state
            .lock()
            .unwrap()
            .account
            .insert(kind.into(), content);
    }

    fn account(&self, kind: &str) -> Value {
        self.state.lock().unwrap().account[kind].clone()
    }

    fn writes(&self) -> Vec<String> {
        self.state.lock().unwrap().writes.clone()
    }
}

fn answer(method: &str, path: &str, body: Value, state: &Mutex<ServerState>) -> (u16, Value) {
    let ok = |value| (200, value);
    let not_found = || (404, json!({"errcode": "M_NOT_FOUND", "error": "not found"}));
    let refused = || (403, json!({"errcode": "M_FORBIDDEN", "error": "no"}));
    let mut state = state.lock().unwrap();
    if path.ends_with("/sync") {
        return ok(sync_response());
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
    if let Some((_, kind)) = path.split_once("/account_data/") {
        if method == "PUT" {
            state.writes.push(format!("PUT account_data/{kind}"));
            state.account.insert(kind.to_owned(), body);
            return ok(json!({}));
        }
        if state.refused == Some(kind) {
            return refused();
        }
        return state.account.get(kind).cloned().map_or_else(not_found, ok);
    }
    if let Some((_, rest)) = path.split_once("/sendToDevice/") {
        let kind = rest.split('/').next().unwrap_or_default();
        state.writes.push(format!("PUT sendToDevice/{kind}"));
        state.sent = body;
        return ok(json!({}));
    }
    if let Some((_, rest)) = path.split_once("/profile/") {
        let (user, field) = rest.split_once('/').unwrap_or((rest, ""));
        if method == "GET" {
            state.profiles_asked.push(user.to_owned());
            if state.profiles_fail {
                return refused();
            }
            return state
                .fields
                .get(user)
                .map_or_else(not_found, |fields| ok(json!(fields)));
        }
        state
            .writes
            .push(format!("{method} profile/{user}/{field}"));
        let fields = state.fields.entry(user.to_owned()).or_default();
        if method == "DELETE" {
            fields.remove(field);
        } else {
            fields.insert(field.to_owned(), body[field].clone());
        }
        return ok(json!({}));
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

fn sync_response() -> Value {
    let state = vec![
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
