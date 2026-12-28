//! Tokens for media servers and the list of them, over HTTPS where the SDK has no request that
//! does it.

use std::sync::OnceLock;

use diddy_rtc::port::{Failure, Reply, Token, TokenRequest, TokenWay, Transport};
use futures_util::{StreamExt as _, pin_mut};
use matrix_sdk::ruma::OwnedServerName;
use matrix_sdk::ruma::api::client::account::request_openid_token;
use matrix_sdk::timeout::timeout;
use matrix_sdk::{Client, Room};
use reqwest::{Response, Url};
use serde_json::Value;

use super::rules::{self, OpenId, failure, refusal};
use super::{REQUEST_WITHIN, TOKEN_WITHIN, http_failure, patient};

/// Far more than a token or a list of media servers needs.
const ANSWER_LIMIT: usize = 64 * 1024;

/// One for all token services, made once: reading the certificates is slow.
fn client() -> Result<reqwest::Client, Failure> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let builder = reqwest::Client::builder();
    // What goes to a service is for it alone. A browser follows redirects by itself.
    #[cfg(not(target_family = "wasm"))]
    let builder = builder.redirect(reqwest::redirect::Policy::none());
    let client = builder
        .build()
        .map_err(|error| Failure::Unreachable(error.to_string()))?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

fn unreachable(error: reqwest::Error) -> Failure {
    Failure::Unreachable(error.without_url().to_string())
}

async fn body(response: Response) -> Result<Vec<u8>, Failure> {
    let chunks = response.bytes_stream();
    pin_mut!(chunks);
    let mut body = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(unreachable)?;
        if body.len() + chunk.len() > ANSWER_LIMIT {
            return Err(Failure::Refused("the answer is too long".to_owned()));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// The body of a successful answer.
async fn answer(response: Response) -> Result<Vec<u8>, Failure> {
    let status = response.status();
    let retry_after = response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = body(response).await;
    if status.is_success() {
        return body;
    }
    let body = body.unwrap_or_default();
    Err(failure(
        refusal(status.as_u16(), &body, retry_after.as_deref()),
        false,
    ))
}

/// The address of `path` below a service that another member may have chosen: HTTPS, or this
/// machine.
pub(super) fn service_address(service: &str, path: &str) -> Option<Url> {
    let mut url = Url::parse(service).ok()?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    let safe = url.scheme() == "https" || (url.scheme() == "http" && local);
    if !safe || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let below = format!("{}/{path}", url.path().trim_end_matches('/'));
    url.set_path(&below);
    url.set_query(None);
    url.set_fragment(None);
    Some(url)
}

pub(super) async fn token(room: &Room, request: TokenRequest) -> Result<Reply, Failure> {
    let token = timeout(exchange(room, request), TOKEN_WITHIN)
        .await
        .map_err(|_| Failure::Unreachable("no token in time".to_owned()))??;
    Ok(Reply::Token(token))
}

async fn exchange(room: &Room, request: TokenRequest) -> Result<Token, Failure> {
    let matrix = room.client();
    if let TokenWay::Homeserver { url, server_name } = &request.way {
        let server_name = server_name
            .as_deref()
            .map(OwnedServerName::try_from)
            .transpose()
            .map_err(|error| Failure::Refused(error.to_string()))?;
        let response = matrix
            .rtc_livekit_get_token(
                url.clone(),
                room.room_id().to_owned(),
                request.slot_id,
                request.member_id,
                server_name,
            )
            .await
            .map_err(|error| http_failure(&error, false))?;
        return Ok(Token {
            url: url.clone(),
            jwt: response.jwt,
        });
    }
    let (Some(user), Some(device_id)) = (matrix.user_id(), matrix.device_id()) else {
        return Err(Failure::Refused("not logged in".to_owned()));
    };
    // A new one for every service: whoever holds it can pose as us.
    let openid = matrix
        .send(request_openid_token::v3::Request::new(user.to_owned()))
        .with_request_config(patient())
        .await
        .map_err(|error| http_failure(&error, false))?;
    let openid = OpenId {
        access_token: openid.access_token,
        token_type: openid.token_type.to_string(),
        matrix_server_name: openid.matrix_server_name.to_string(),
        expires_in: openid.expires_in.as_secs(),
    };
    let room_id = room.room_id().as_str();
    let (service, path, sent) = rules::service_request(
        &request,
        room_id,
        user.as_str(),
        device_id.as_str(),
        &openid,
    )
    .ok_or(Failure::Unsupported)?;
    let address = service_address(service, path)
        .ok_or_else(|| Failure::Refused("the token service has no safe address".to_owned()))?;
    let response = client()?
        .post(address.clone())
        .header("content-type", "application/json")
        .body(sent.to_string())
        .send()
        .await
        .map_err(unreachable)?;
    if response.url() != &address {
        return Err(Failure::Refused("the token service redirects".to_owned()));
    }
    let body = answer(response).await?;
    rules::service_token(&body).ok_or_else(|| Failure::Refused("no token in the answer".to_owned()))
}

/// A GET of the homeserver's through the SDK's connection, so that its proxy and certificates
/// hold.
async fn get(matrix: &Client, url: Url, authenticated: bool) -> Result<Response, Failure> {
    let mut request = matrix.http_client().raw().get(url);
    if authenticated && let Some(token) = matrix.access_token() {
        request = request.bearer_auth(token);
    }
    request.send().await.map_err(unreachable)
}

/// The list under `field` of a transports endpoint. Read by hand: ruma gives up on the whole list
/// for one entry it does not like.
async fn listed(matrix: &Client, path: &str, field: &str) -> Result<Vec<Transport>, Failure> {
    let url = matrix
        .homeserver()
        .join(path)
        .map_err(|error| Failure::Refused(error.to_string()))?;
    let mut response = get(matrix, url.clone(), true).await?;
    // The token may just have expired: any request of the SDK's renews it.
    if response.status() == 401 {
        matrix
            .whoami()
            .await
            .map_err(|error| http_failure(&error, false))?;
        response = get(matrix, url, true).await?;
    }
    let body: Value = serde_json::from_slice(&answer(response).await?)
        .map_err(|error| Failure::Refused(error.to_string()))?;
    Ok(rules::transports(&body[field]))
}

async fn well_known(matrix: &Client) -> Option<Vec<Transport>> {
    let server = match matrix.server() {
        Some(server) => server,
        None => Url::parse(&format!("https://{}", matrix.user_id()?.server_name())).ok()?,
    };
    let url = server.join("/.well-known/matrix/client").ok()?;
    let body = answer(get(matrix, url, false).await.ok()?).await.ok()?;
    Some(rules::well_known_transports(
        &serde_json::from_slice(&body).ok()?,
    ))
}

pub(super) async fn transports(matrix: &Client) -> Result<Reply, Failure> {
    timeout(find_transports(matrix), REQUEST_WITHIN)
        .await
        .map_err(|_| Failure::Unreachable("no list of media servers in time".to_owned()))?
}

async fn find_transports(matrix: &Client) -> Result<Reply, Failure> {
    let features = matrix
        .supported_versions()
        .await
        .map_err(|error| http_failure(&error, false))?
        .features;
    let stable = features
        .iter()
        .any(|feature| feature.as_str() == "org.matrix.msc4143.stable");
    let found = if stable {
        listed(matrix, "/_matrix/client/v1/rtc/transports", "transports").await
    } else {
        let path = "/_matrix/client/unstable/org.matrix.msc4143/rtc/transports";
        listed(matrix, path, "rtc_transports").await
    };
    if let Ok(found) = &found
        && !found.is_empty()
    {
        return Ok(Reply::Transports(found.clone()));
    }
    let named = well_known(matrix).await.unwrap_or_default();
    match found {
        // A server that could not be asked has not said that it has none.
        Err(error) if named.is_empty() && error != Failure::Unsupported => Err(error),
        _ => Ok(Reply::Transports(named)),
    }
}
