//! Requests the homeserver passes on to another server: somebody's profile, a
//! room's address, a room to join, the page behind a link.
//!
//! When that other server is gone, the homeserver answers 502. The SDK takes
//! this for trouble of the homeserver itself and repeats the request for 15
//! minutes, unless it is told otherwise. Meanwhile a spinner turns, and
//! whatever waits for its turn after this request waits as well.

use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::Metadata as _;
use matrix_sdk::ruma::api::client::alias::get_alias;
use matrix_sdk::ruma::api::client::membership::join_room_by_id_or_alias;
use matrix_sdk::ruma::api::client::profile::get_profile;
use matrix_sdk::ruma::api::client::{authenticated_media, media};
use matrix_sdk::ruma::{
    MilliSecondsSinceUnixEpoch, OwnedServerName, RoomAliasId, RoomId, RoomOrAliasId, UserId,
};
use matrix_sdk::{Client, HttpResult, Room, RoomState};
use serde_json::value::RawValue;

/// Two tries. The second is for a homeserver that was only busy, or that asks
/// to slow down and says for how long.
fn two_tries() -> RequestConfig {
    RequestConfig::default().retry_limit(2)
}

/// With the access token, which Ruma leaves out because the specification asks
/// for none: Synapse with `require_auth_for_profile_requests` answers 401
/// without it.
pub(crate) async fn profile(
    client: &Client,
    user: &UserId,
) -> HttpResult<get_profile::v3::Response> {
    client
        .send(get_profile::v3::Request::new(user.to_owned()))
        .with_request_config(two_tries().force_auth())
        .await
}

/// Which room has the address `alias`, and which servers know the room.
pub(crate) async fn room_alias(
    client: &Client,
    alias: &RoomAliasId,
) -> HttpResult<get_alias::v3::Response> {
    client
        .send(get_alias::v3::Request::new(alias.to_owned()))
        .with_request_config(two_tries())
        .await
}

/// [`Client::join_room_by_id_or_alias`], which cannot be told how often to try.
pub(crate) async fn join(
    client: &Client,
    target: &RoomOrAliasId,
    via: &[OwnedServerName],
) -> matrix_sdk::Result<Room> {
    // With an invite the SDK reads who sent it before it joins, and does more
    // with it afterwards.
    let invited = <&RoomId>::try_from(target)
        .ok()
        .and_then(|room_id| client.get_room(room_id))
        .is_some_and(|room| room.state() == RoomState::Invited);
    if invited {
        return client.join_room_by_id_or_alias(target, via).await;
    }
    let mut request = join_room_by_id_or_alias::v3::Request::new(target.to_owned());
    request.via = via.to_vec();
    let joined = client
        .send(request)
        .with_request_config(two_tries())
        .await?;
    // Changes nothing on the server any more, but tells the SDK's store.
    client.join_room_by_id(&joined.room_id).await
}

/// [`matrix_sdk::media::Media::get_media_preview`], which cannot be told how
/// often to try.
pub(crate) async fn link_preview(
    client: &Client,
    url: &str,
    sent: Option<MilliSecondsSinceUnixEpoch>,
) -> matrix_sdk::Result<Option<Box<RawValue>>> {
    use authenticated_media::get_media_preview::v1;
    let versions = client.supported_versions().await?;
    if v1::Request::PATH_BUILDER.is_supported(&versions) {
        let mut request = v1::Request::new(url.to_owned());
        request.ts = sent;
        let answer = client.send(request).with_request_config(two_tries());
        return Ok(answer.await?.data);
    }
    #[allow(deprecated)]
    let request = {
        let mut request = media::get_media_preview::v3::Request::new(url.to_owned());
        request.ts = sent;
        request
    };
    let answer = client.send(request).with_request_config(two_tries());
    Ok(answer.await?.data)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::time::{Duration, Instant};

    use matrix_sdk::ruma::{room_alias_id, room_id, user_id};
    use matrix_sdk::test_utils::mocks::MatrixMockServer;
    use matrix_sdk::test_utils::wiremock::matchers::{any, header_exists, path_regex};
    use matrix_sdk::test_utils::wiremock::{Mock, ResponseTemplate};
    use serde_json::json;

    use super::*;

    /// A client that repeats requests as the app's does, not the test client,
    /// which never repeats one, on a server for which every other one is gone.
    async fn client(server: &MatrixMockServer) -> Client {
        let client = server
            .client_builder()
            .on_builder(|builder| builder.request_config(RequestConfig::default()))
            .build()
            .await;
        Mock::given(any())
            .respond_with(ResponseTemplate::new(502).set_body_json(json!({
                "errcode": "M_UNKNOWN", "error": "Failed to fetch",
            })))
            .with_priority(10)
            .mount(server.server())
            .await;
        client
    }

    async fn asked(server: &MatrixMockServer, path: &str) -> usize {
        let requests = server
            .server()
            .received_requests()
            .await
            .unwrap_or_default();
        let of_path = |request: &&_| -> bool {
            let request: &matrix_sdk::test_utils::wiremock::Request = request;
            request.url.path().contains(path)
        };
        requests.iter().filter(of_path).count()
    }

    #[tokio::test]
    async fn a_server_that_is_gone_is_asked_for_twice() {
        let server = MatrixMockServer::new().await;
        let client = client(&server).await;
        let alias = room_alias_id!("#room:gone.example");
        let start = Instant::now();
        let limit = Duration::from_secs(20);
        let all = tokio::time::timeout(limit, async {
            tokio::join!(
                async { profile(&client, user_id!("@a:gone.example")).await.is_err() },
                async { room_alias(&client, alias).await.is_err() },
                async { join(&client, alias.into(), &[]).await.is_err() },
                async {
                    let url = "https://gone.example";
                    link_preview(&client, url, None).await.is_err()
                },
            )
        });
        assert_eq!(
            all.await,
            Ok((true, true, true, true)),
            "{:?}",
            start.elapsed()
        );
        for path in ["/profile/", "/directory/room/", "/join/", "/preview_url"] {
            assert_eq!(asked(&server, path).await, 2, "{path}");
        }
    }

    /// #1331: a homeserver may tell profiles only to its users.
    #[tokio::test]
    async fn a_profile_is_asked_for_with_the_access_token() {
        let server = MatrixMockServer::new().await;
        let client = client(&server).await;
        Mock::given(path_regex("/profile/"))
            .and(header_exists("authorization"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"displayname": "A"})))
            .mount(server.server())
            .await;
        let answer = profile(&client, user_id!("@a:example.org")).await.unwrap();
        assert_eq!(answer.data.get("displayname"), Some(&json!("A")));
    }

    #[tokio::test]
    async fn a_joined_room_is_known_at_once() {
        let server = MatrixMockServer::new().await;
        let client = client(&server).await;
        let room_id = room_id!("!room:example.org");
        Mock::given(path_regex("/join"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "room_id": room_id })))
            .mount(server.server())
            .await;
        let alias = room_alias_id!("#room:example.org");
        let room = join(&client, alias.into(), &[]).await.unwrap();
        assert_eq!((room.room_id(), room.state()), (room_id, RoomState::Joined));
    }
}
