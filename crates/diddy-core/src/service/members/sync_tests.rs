//! The open member list follows what sync brings.

use serde_json::json;

use super::super::test_homeserver::{ALICE, BOT, Events, Homeserver, sign_in};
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
