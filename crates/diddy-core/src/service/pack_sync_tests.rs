//! Image packs on a homeserver that, like a real one, sends a client only the
//! state events it asks for.

use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::sync::RoomUpdates;
use serde_json::{Value, json};

use super::oauth::tests::quit;
use super::test_homeserver::{ALICE, Events, Homeserver, sign_in, until};
use super::*;
use crate::stickers::{EMOTE_ROOMS, ROOM_EMOTES};

const ROOM: &str = "!room:x.org";
/// A space that [`ROOM`] is in.
const SPACE: &str = "!space:x.org";
/// Alice uses the packs of this room everywhere.
const FAVOURITE: &str = "!favourite:x.org";

async fn start() -> (
    Homeserver,
    matrix_sdk::test_utils::wiremock::MockServer,
    tempfile::TempDir,
    Core,
    Events,
) {
    let started = Homeserver::start(ROOM).await;
    let homeserver = &started.0;
    homeserver.add_room(SPACE, json!({"type": "m.space"}));
    homeserver.set(
        SPACE,
        "m.space.child",
        ROOM,
        ALICE,
        json!({"via": ["x.org"]}),
    );
    homeserver.add_room(FAVOURITE, json!({}));
    let favourites = json!({"rooms": {(FAVOURITE): {"": {}}}});
    homeserver.lock().account_data = vec![json!({"type": EMOTE_ROOMS, "content": favourites})];
    started
}

fn pack(name: &str) -> Value {
    json!({
        "pack": {"display_name": name},
        "images": {name: {"url": format!("mxc://x.org/{name}")}},
    })
}

/// The packs the emoji board of [`ROOM`] has.
async fn shown(core: &Core) -> Vec<String> {
    let packs = core.sticker_packs(Some(ROOM.to_owned())).await.unwrap();
    packs.into_iter().map(|pack| pack.name).collect()
}

/// Returns once the board has these packs. It reads them when it opens and
/// when it hears of a change.
async fn until_shown(core: &Core, events: &Events, wanted: &[&str]) {
    while shown(core).await != wanted {
        events
            .wait(&format!("packs {wanted:?}"), |event| {
                matches!(event, CoreEvent::StickerPacksChanged).then_some(())
            })
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_packs_of_a_room_its_spaces_and_the_favourites_show() {
    let (homeserver, server, _dir, core, events) = start().await;
    for (room, name) in [(ROOM, "room"), (SPACE, "space"), (FAVOURITE, "favourite")] {
        homeserver.set(room, ROOM_EMOTES, "", ALICE, pack(name));
    }
    homeserver.set(FAVOURITE, ROOM_EMOTES, "other", ALICE, pack("not enabled"));
    let client = sign_in(&homeserver, &core, &server, &events).await;

    // Sync brings what the SDK asks for, and that is not the packs.
    let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();
    let stored = room.get_state_events(StateEventType::from(ROOM_EMOTES));
    assert_eq!(stored.await.unwrap().len(), 0);
    until_shown(&core, &events, &["favourite", "room", "space"]).await;

    // Asked once, about these rooms at once, and not at every key.
    for _ in 0..10 {
        shown(&core).await;
    }
    let asked = std::mem::take(&mut homeserver.lock().asked);
    assert_eq!(asked, [[FAVOURITE, ROOM, SPACE]]);

    // Changes come with sync.
    homeserver.send(ROOM, ROOM_EMOTES, "second", ALICE, pack("second"));
    homeserver.send(FAVOURITE, ROOM_EMOTES, "", ALICE, pack("changed"));
    homeserver.send(SPACE, ROOM_EMOTES, "", ALICE, json!({}));
    until_shown(&core, &events, &["changed", "room", "second"]).await;
    assert!(homeserver.lock().asked.is_empty());

    // One that sync left out: only that room is asked about.
    homeserver.set(ROOM, ROOM_EMOTES, "", ALICE, json!({}));
    homeserver.lock().gap = true;
    homeserver.say(ROOM, "much later");
    until("a request for the room", async || {
        shown(&core).await;
        homeserver.lock().asked.iter().any(|rooms| rooms == &[ROOM])
    })
    .await;
    until_shown(&core, &events, &["changed", "second"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn packs_are_remembered_until_the_server_says_otherwise() {
    let (homeserver, server, dir, core, events) = start().await;
    homeserver.set(ROOM, ROOM_EMOTES, "", ALICE, pack("room"));
    homeserver.set(SPACE, ROOM_EMOTES, "", ALICE, pack("space"));
    sign_in(&homeserver, &core, &server, &events).await;
    until_shown(&core, &events, &["room", "space"]).await;
    // The server changes in between, or the old core could ask it once more.
    let quit = async |core: Core| {
        let quit = tokio::task::spawn_blocking(move || quit(core));
        quit.await.unwrap();
    };
    let start = async || {
        let (core, events) = Core::new(AppPaths::in_dir(dir.path())).unwrap();
        assert!(core.restore().await.unwrap());
        (core, Events(events))
    };

    // The server says nothing about packs.
    quit(core).await;
    homeserver.lock().refuses = true;
    homeserver.lock().asked.clear();
    let (core, _events) = start().await;
    assert_eq!(shown(&core).await, ["room", "space"]);
    until("a request", async || !homeserver.lock().asked.is_empty()).await;
    assert_eq!(shown(&core).await, ["room", "space"]);

    // A pack that was removed meanwhile goes away.
    quit(core).await;
    homeserver.lock().refuses = false;
    homeserver.set(ROOM, ROOM_EMOTES, "", ALICE, json!({}));
    let (core, events) = start().await;
    assert_eq!(shown(&core).await, ["room", "space"]);
    until_shown(&core, &events, &["space"]).await;

    // Nothing is kept of a room the user has left.
    let client = core.client().await.unwrap();
    let kept = async || {
        let key = format!("diddy.room-packs.{SPACE}");
        let stored = client.state_store().get_custom_value(key.as_bytes());
        stored.await.unwrap().is_some()
    };
    assert!(kept().await);
    let mut updates = RoomUpdates::default();
    let space = RoomId::parse(SPACE).unwrap();
    updates.left.insert(space, Default::default());
    core.packs_synced(&client, &updates);
    until("the packs are forgotten", async || !kept().await).await;
}
