//! The requests against a mock homeserver.

use std::time::Duration;

use diddy_rtc::port::{Input, TokenRequest, TokenWay};
use matrix_sdk::ruma::{event_id, room_id};
use matrix_sdk::test_utils::mocks::MatrixMockServer;
use matrix_sdk_test::JoinedRoomBuilder;
use serde_json::json;
use wiremock::matchers::{method, path, path_regex, query_param};
use wiremock::{Mock, ResponseTemplate};

use super::*;

async fn setup() -> (MatrixMockServer, Matrix) {
    let server = MatrixMockServer::new().await;
    server.mock_versions().ok().mount().await;
    let client = server.client_builder().build().await;
    let room = server.sync_joined_room(&client, room_id!("!r:x")).await;
    server.mock_room_state_encryption().plain().mount().await;
    let matrix = Matrix::new(room, KeyTrust::AllDevices);
    (server, matrix)
}

async fn mount(server: &MatrixMockServer, verb: &str, at: &str, status: u16, body: Value) {
    Mock::given(method(verb))
        .and(path_regex(at.to_owned()))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(server.server())
        .await;
}

fn state_leave() -> Request {
    Request::Schedule {
        event: Outgoing {
            event_type: "org.matrix.msc3401.call.member".to_owned(),
            place: Place::State {
                state_key: "_@example:localhost_D".to_owned(),
            },
            content: json!({}),
        },
        after: Duration::from_secs(30),
    }
}

#[tokio::test]
async fn an_old_server_is_asked_the_old_way_and_remembered() {
    let (server, matrix) = setup().await;
    let unknown = json!({"errcode": "M_UNRECOGNIZED", "error": "?"});
    mount(&server, "PUT", "/delayed_event/", 404, unknown.clone()).await;
    Mock::given(method("PUT"))
        .and(path_regex("/state/org.matrix.msc3401.call.member/"))
        .and(query_param("org.matrix.msc4140.delay", "30000"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"delay_id": "d"})))
        .expect(1)
        .mount(server.server())
        .await;
    Mock::given(method("POST"))
        .and(path(
            "/_matrix/client/unstable/org.matrix.msc4140/delayed_events/d",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(server.server())
        .await;

    let scheduled = matrix.run(state_leave()).await;
    let delay_id = "d".to_owned();
    assert_eq!(
        scheduled,
        Ok(Reply::Scheduled {
            delay_id: delay_id.clone()
        })
    );
    assert_eq!(
        matrix.run(Request::Restart { delay_id }).await,
        Ok(Reply::Done)
    );

    // The old way cannot make a delayed event sticky.
    let sticky = Request::Schedule {
        event: Outgoing {
            event_type: "m.rtc.member".to_owned(),
            place: Place::Sticky {
                lasts: Duration::from_secs(60),
            },
            content: json!({}),
        },
        after: Duration::from_secs(30),
    };
    assert_eq!(matrix.run(sticky).await, Err(Failure::Unsupported));
}

#[tokio::test]
async fn a_delayed_event_that_is_no_longer_there_is_gone() {
    let (server, matrix) = setup().await;
    let body = json!({"errcode": "M_NOT_FOUND", "error": "?"});
    mount(&server, "POST", "/delayed_events/d/restart", 404, body).await;
    let delay_id = "d".to_owned();
    assert_eq!(
        matrix.run(Request::Restart { delay_id }).await,
        Err(Failure::Gone)
    );
}

#[tokio::test]
async fn why_scheduling_failed_is_read_from_the_capabilities() {
    let (server, matrix) = setup().await;
    // Synapse before 1.157 says it in fields that ruma drops.
    let body = json!({"errcode": "M_UNKNOWN", "error": "?"});
    mount(&server, "PUT", "/delayed_event/", 400, body).await;
    let capabilities = json!({"capabilities": {"m.delayed_events":
        {"max_delay_ms": 10000, "max_scheduled": 10}}});
    mount(&server, "GET", "/capabilities$", 200, capabilities).await;
    let most = Some(Duration::from_secs(10));
    assert_eq!(
        matrix.run(state_leave()).await,
        Err(Failure::TooLong { most })
    );
}

#[tokio::test]
async fn a_token_service_is_shown_an_openid_token() {
    let (server, matrix) = setup().await;
    let openid = json!({
        "access_token": "o", "token_type": "Bearer",
        "matrix_server_name": "localhost", "expires_in": 3600,
    });
    mount(&server, "POST", "/openid/request_token", 200, openid).await;
    let token = json!({"url": "wss://sfu", "jwt": "j"});
    mount(&server, "POST", "^/jwt/get_token$", 200, token).await;
    mount(&server, "POST", "^/moved/sfu/get$", 307, json!({})).await;
    let request = |way| {
        Request::Token(TokenRequest {
            way,
            slot_id: "m.call#ROOM".to_owned(),
            member_id: "me".to_owned(),
        })
    };
    let service = format!("{}/jwt/", server.uri()).replace("127.0.0.1", "localhost");
    let got = matrix.run(request(TokenWay::Service { service })).await;
    let Ok(Reply::Token(got)) = got else {
        panic!("no token: {got:?}");
    };
    assert_eq!((got.url.as_str(), got.jwt.as_str()), ("wss://sfu", "j"));
    let service = format!("{}/moved", server.uri());
    let moved = matrix.run(request(TokenWay::OldService { service })).await;
    assert!(matches!(moved, Err(Failure::Refused(_))), "{moved:?}");
    let service = "http://sfu.example.org".to_owned();
    let clear = matrix.run(request(TokenWay::Service { service })).await;
    assert!(matches!(clear, Err(Failure::Refused(_))), "{clear:?}");
}

#[tokio::test]
async fn a_transport_that_does_not_parse_does_not_hide_the_others() {
    let (server, matrix) = setup().await;
    let list = json!({"rtc_transports": [
        {"type": "m.livekit"},
        {"type": "m.livekit", "url": "wss://sfu"},
    ]});
    mount(&server, "GET", "/rtc/transports$", 200, list).await;
    let got = matrix.run(Request::Transports).await;
    let Ok(Reply::Transports(found)) = got else {
        panic!("no transports: {got:?}");
    };
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].url.as_deref(), Some("wss://sfu"));
}

async fn asked_for_transports(server: &MatrixMockServer) -> bool {
    let requests = server.server().received_requests().await;
    let mut paths = requests.iter().flatten().map(|it| it.url.path());
    paths.any(|path| path.ends_with("/rtc/transports"))
}

#[tokio::test]
async fn the_media_servers_are_asked_for_while_the_slots_are() {
    let (server, matrix) = setup().await;
    let slow = ResponseTemplate::new(404).set_delay(Duration::from_secs(10));
    Mock::given(method("GET"))
        .and(path_regex("/state/.*rtc[.]slot/"))
        .respond_with(slow)
        .mount(server.server())
        .await;
    let asked = async {
        while !asked_for_transports(&server).await {
            matrix_sdk::sleep::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        biased;
        _ = matrix.listen(true) => panic!("the slots were waited for first"),
        () = asked => {}
    }
}

#[tokio::test]
async fn what_was_asked_ahead_answers_only_the_first_question() {
    let (server, matrix) = setup().await;
    let list = json!({"rtc_transports": [{"type": "m.livekit", "url": "wss://sfu"}]});
    Mock::given(method("GET"))
        .and(path_regex("/rtc/transports$"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(server.server())
        .await;
    mount(&server, "GET", "/rtc/transports$", 200, list).await;
    let (_listener, _) = matrix.listen(true).await.unwrap();

    // Its failure is the answer, as if it had been asked for now.
    let first = matrix.run(Request::Transports).await;
    assert!(first.is_err(), "{first:?}");
    let second = matrix.run(Request::Transports).await;
    let Ok(Reply::Transports(found)) = second else {
        panic!("no transports: {second:?}");
    };
    assert_eq!(found.len(), 1);
}

async fn next_room(listener: &Listener) -> diddy_rtc::port::CallRoom {
    loop {
        let input = matrix_sdk::timeout::timeout(listener.inputs.recv(), Duration::from_secs(10))
            .await
            .expect("an input")
            .expect("a listener");
        if let Input::Room(room) = input {
            return room;
        }
    }
}

#[tokio::test]
async fn the_room_is_told_at_once_and_after_changes() {
    let (server, matrix) = setup().await;
    let client = matrix.room.client();
    let (listener, _) = matrix.listen(false).await.unwrap();
    assert!(next_room(&listener).await.events.is_empty());

    let member = json!({
        "type": "org.matrix.msc3401.call.member", "state_key": "_@a:x_D",
        "sender": "@a:x", "event_id": "$member", "origin_server_ts": 5,
        "content": {"application": "m.call"},
    });
    let joined = JoinedRoomBuilder::new(room_id!("!r:x"))
        .add_state_bulk([serde_json::from_value::<Raw<_>>(member).unwrap()]);
    server.sync_room(&client, joined).await;
    let room = next_room(&listener).await;
    assert_eq!(room.events.len(), 1);
    assert_eq!(room.events[0].event_id, event_id!("$member").as_str());
    assert_eq!(room.events[0].content["application"], "m.call");
    assert!(room.joined.is_some_and(|joined| joined.contains("@a:x")));
}

#[tokio::test]
async fn a_slot_comes_from_the_server_as_the_sync_leaves_it_out() {
    let (server, matrix) = setup().await;
    let slot = json!({
        "type": "org.matrix.msc4143.rtc.slot", "state_key": "m.call#ROOM", "event_id": "$slot",
        "sender": "@ben:x", "origin_server_ts": 1, "content": { "status": "open" },
    });
    let at = "/state/org.matrix.msc4143.rtc.slot/m.call%23ROOM";
    mount(&server, "GET", at, 200, slot).await;
    let (_listener, room) = matrix.listen(true).await.unwrap();
    let ids: Vec<_> = room.events.iter().map(|it| it.event_id.as_str()).collect();
    assert_eq!(ids, ["$slot"]);
    let (_listener, room) = matrix.listen(false).await.unwrap();
    assert!(room.events.is_empty());
}
