//! The open member list follows what sync brings.

use serde_json::json;

use super::super::test_homeserver::{ALICE, BOT, Events, Homeserver, sign_in, until};
use super::*;

const ROOM: &str = "!room:x.org";

/// Waits for a list with exactly these people in it, by ID and name.
async fn shows(events: &Events, people: &[(&str, Option<&str>)]) {
    events
        .wait(&format!("the members {people:?}"), |event| {
            let CoreEvent::Members { result, .. } = event else {
                return None;
            };
            let list = result.unwrap();
            let mut listed: Vec<_> = (list.members.iter())
                .map(|member| (member.user_id.as_str(), member.display_name.as_deref()))
                .collect();
            listed.sort_unstable();
            (!list.incomplete && listed == people).then_some(())
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_changed_member_does_not_bring_all_members_again() {
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    homeserver.lock().members_asked = Some(0);
    let _client = sign_in(&homeserver, &core, &server, &events).await;
    core.open_members(ROOM.to_owned());
    shows(&events, &[(ALICE, None), (BOT, None)]).await;
    let asked = homeserver.lock().members_asked;

    let named = |name: &str| json!({"membership": "join", "displayname": name});
    homeserver.send(ROOM, "m.room.member", BOT, BOT, named("Robot"));
    shows(&events, &[(ALICE, None), (BOT, Some("Robot"))]).await;

    // After a gap the SDK no longer trusts its members and asks the server as
    // soon as somebody wants all of them.
    homeserver.lock().gap = true;
    homeserver.send(ROOM, "m.room.member", BOT, BOT, named("Android"));
    shows(&events, &[(ALICE, None), (BOT, Some("Android"))]).await;

    let banned = json!({"membership": "ban"});
    homeserver.send(ROOM, "m.room.member", BOT, ALICE, banned);
    shows(&events, &[(ALICE, None)]).await;
    assert_eq!(homeserver.lock().members_asked, asked);
}

/// Who is in the next list that comes.
async fn next_list(events: &Events) -> Vec<String> {
    events
        .wait("a member list", |event| {
            let CoreEvent::Members { result, .. } = event else {
                return None;
            };
            let list = result.unwrap();
            let mut listed: Vec<_> = (list.members.iter())
                .map(|member| member.user_id.clone())
                .collect();
            listed.sort_unstable();
            Some(listed)
        })
        .await
}

#[tokio::test(flavor = "multi_thread")]
async fn going_back_to_a_room_shows_its_last_list_until_it_is_read_again() {
    let (homeserver, server, _dir, core, events) = Homeserver::start(ROOM).await;
    homeserver.lock().members_asked = Some(0);
    let client = sign_in(&homeserver, &core, &server, &events).await;
    core.open_members(ROOM.to_owned());
    shows(&events, &[(ALICE, None), (BOT, None)]).await;
    core.close_members(ROOM);

    let banned = json!({"membership": "ban"});
    homeserver.send(ROOM, "m.room.member", BOT, ALICE, banned);
    let room = client.get_room(&RoomId::parse(ROOM).unwrap()).unwrap();
    let bot = UserId::parse(BOT).unwrap();
    until("the ban", async || {
        let member = room.get_member_no_sync(&bot).await.unwrap();
        member.is_some_and(|member| *member.membership() == MembershipState::Ban)
    })
    .await;
    core.open_members(ROOM.to_owned());
    assert_eq!(next_list(&events).await, [ALICE, BOT]);
    assert_eq!(next_list(&events).await, [ALICE]);

    // The last list does not have those who were banned.
    core.close_members(ROOM);
    core.open_all_members(ROOM.to_owned());
    assert_eq!(next_list(&events).await, [ALICE, BOT]);
    core.close_members(ROOM);

    let kept = || {
        let mut recent = core.inner.members.recent();
        let session = recent.session();
        recent.get(session, ROOM).map(|list| list.members.len())
    };
    assert_eq!(kept(), Some(1));
    core.release_memory();
    assert_eq!(kept(), None);

    core.open_members(ROOM.to_owned());
    assert_eq!(next_list(&events).await, [ALICE]);
    assert_eq!(kept(), Some(1));
    // After a kick of our own it would be wrong.
    core.close_members(ROOM);
    core.reload_members(ROOM);
    assert_eq!(kept(), None);

    core.open_members(ROOM.to_owned());
    assert_eq!(next_list(&events).await, [ALICE]);
    assert_eq!(kept(), Some(1));
    core.logout_locally().await.unwrap();
    assert_eq!(kept(), None);
}
