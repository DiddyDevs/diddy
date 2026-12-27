//! Bots on a homeserver that, like a real one, sends a client only the state
//! events it asks for (#916).

use matrix_sdk::ruma::RoomId;
use matrix_sdk::ruma::events::StateEventType;
use serde_json::{Value, json};

use super::test_homeserver::{ALICE, BOT, Events, Homeserver, sign_in};
use super::*;
use crate::bot_announcements::BOT_EVENT;
use crate::bot_commands::COMMANDS_EVENT;

const ROOM: &str = "!room:x.org";

/// The room's bots in the timeline are exactly these.
async fn show_bots(events: &Events, bots: &[&str]) {
    events
        .wait(&format!("bots {bots:?}"), |event| match event {
            CoreEvent::RoomSenders { senders, .. } => [BOT, ALICE, "@new:x.org"]
                .iter()
                .all(|user| senders.is_bot(user) == bots.contains(user))
                .then_some(()),
            _ => None,
        })
        .await;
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
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    homeserver.set(ROOM, BOT_EVENT, BOT, BOT, json!({"v": 1}));
    homeserver.set(ROOM, COMMANDS_EVENT, BOT, BOT, list("play"));
    let client = sign_in(&homeserver, &core, &server, &events).await;
    let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();

    // Sync brings what the SDK asks for, and that is not the bot.
    let stored = async |kind: &str| {
        let kind = StateEventType::from(kind);
        room.get_state_events(kind).await.unwrap().len()
    };
    assert_eq!(stored("m.room.name").await, 1);
    assert_eq!(stored(BOT_EVENT).await + stored(COMMANDS_EVENT).await, 0);

    assert_eq!(commands(&core).await, ["play"]);
    core.open_room(ROOM.to_owned()).await.unwrap();
    show_bots(&events, &[BOT]).await;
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
    let asked = homeserver.lock().asked.len();
    homeserver.send(ROOM, COMMANDS_EVENT, BOT, BOT, list("pause"));
    homeserver.send(ROOM, BOT_EVENT, "@new:x.org", "@new:x.org", json!({"v": 1}));
    show_bots(&events, &[BOT, "@new:x.org"]).await;
    assert_eq!(commands(&core).await, ["pause"]);
    homeserver.send(ROOM, COMMANDS_EVENT, BOT, BOT, json!({}));
    homeserver.send(ROOM, BOT_EVENT, BOT, BOT, json!({}));
    show_bots(&events, &["@new:x.org"]).await;
    assert_eq!(commands(&core).await, [""; 0]);
    assert_eq!(homeserver.lock().asked.len(), asked);

    // One that sync left out: the server is asked again.
    homeserver.set(ROOM, BOT_EVENT, BOT, BOT, json!({"v": 1}));
    homeserver.lock().gap = true;
    homeserver.say(ROOM, "much later");
    show_bots(&events, &[BOT, "@new:x.org"]).await;
}

/// The list is read once, so it has to wait for the bots, which the server is
/// asked for at the same time as for the members.
#[tokio::test(flavor = "multi_thread")]
async fn the_members_in_the_room_settings_have_their_bots() {
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    homeserver.set(ROOM, BOT_EVENT, BOT, BOT, json!({"v": 1}));
    sign_in(&homeserver, &core, &server, &events).await;
    let members = core.room_member_list(ROOM.to_owned()).await.unwrap();
    let mut members: Vec<_> = members
        .members
        .into_iter()
        .map(|member| (member.user_id, member.bot))
        .collect();
    members.sort();
    assert_eq!(members, [(ALICE.to_owned(), false), (BOT.to_owned(), true)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_refuses_is_not_asked_at_every_key() {
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    homeserver.lock().refuses = true;
    sign_in(&homeserver, &core, &server, &events).await;
    for _ in 0..10 {
        assert_eq!(commands(&core).await, [""; 0]);
    }
    // Once, and once more if the first sync was still coming in.
    assert!(homeserver.lock().asked.len() <= 2);

    // What sync brings shows all the same.
    core.open_room(ROOM.to_owned()).await.unwrap();
    homeserver.send(ROOM, COMMANDS_EVENT, BOT, BOT, list("play"));
    show_bots(&events, &[BOT]).await;
    assert_eq!(commands(&core).await, ["play"]);
}
