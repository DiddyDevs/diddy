//! What is decided about the answers and events of the SDK: plain data in, plain data out.

use std::collections::{BTreeSet, HashSet, VecDeque};
use std::time::Duration;

use diddy_rtc::names;
use diddy_rtc::port::{Failure, Origin, RoomEvent, Token, TokenRequest, TokenWay, Transport};
use diddy_rtc::view::KeyRefusal;
use matrix_sdk::deserialized_responses::{EncryptionInfo, VerificationLevel, VerificationState};
use serde_json::{Value, json};

use super::KeyTrust;

/// What a server said instead of doing what was asked.
#[derive(Debug, Default)]
pub(super) struct Refusal {
    pub status: u16,
    pub errcode: String,
    pub message: String,
    pub retry_after: Option<Duration>,
    /// The longest delay the server allows, where it says.
    pub most: Option<Duration>,
}

/// How much of a server's words is kept.
const MESSAGE_LIMIT: usize = 200;

/// PROTOCOL.md 1.7. `delayed` is for a request about an event that was scheduled before, which
/// alone can be gone.
pub(super) fn failure(refusal: Refusal, delayed: bool) -> Failure {
    let Refusal {
        status,
        errcode,
        message,
        retry_after,
        most,
    } = refusal;
    let words = || {
        let message: String = message.chars().take(MESSAGE_LIMIT).collect();
        format!("{status} {errcode} {message}")
    };
    match errcode.as_str() {
        "M_DELAY_TOO_LARGE" | "ORG.MATRIX.MSC4140_DELAY_TOO_LARGE" => Failure::TooLong { most },
        "M_UNRECOGNIZED" => Failure::Unsupported,
        "M_LIMIT_EXCEEDED" => Failure::Limited(retry_after),
        _ if status == 429 => Failure::Limited(retry_after),
        _ if delayed && (status == 409 || (status == 404 && errcode == "M_NOT_FOUND")) => {
            Failure::Gone
        }
        "M_FORBIDDEN" => Failure::Forbidden(words()),
        _ if status >= 500 => Failure::Unreachable(words()),
        _ => Failure::Refused(words()),
    }
}

/// The error of an answer that is not one of the SDK's, with what the header said of when to try
/// again.
pub(super) fn refusal(status: u16, body: &[u8], retry_after: Option<&str>) -> Refusal {
    let body: Value = serde_json::from_slice(body).unwrap_or_default();
    let text = |name: &str| body[name].as_str().unwrap_or_default().to_owned();
    Refusal {
        status,
        errcode: text("errcode"),
        message: text("error"),
        retry_after: retry_after
            .and_then(|seconds| seconds.trim().parse().ok())
            .map(Duration::from_secs)
            .or_else(|| body["retry_after_ms"].as_u64().map(Duration::from_millis)),
        most: None,
    }
}

/// What the `m.delayed_events` capability allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DelayLimit {
    Off,
    /// `None` if the server does not say, as older ones do not.
    Most(Option<Duration>),
}

pub(super) fn delay_limit(capability: Option<&Value>) -> DelayLimit {
    let Some(capability) = capability else {
        return DelayLimit::Most(None);
    };
    let longest = capability["max_delay_ms"].as_u64();
    if longest == Some(0) || capability["max_scheduled"].as_u64() == Some(0) {
        return DelayLimit::Off;
    }
    DelayLimit::Most(longest.map(Duration::from_millis))
}

/// Whether a delayed event may be asked for at all.
pub(super) fn check_delay(limit: DelayLimit, after: Duration) -> Result<(), Failure> {
    match limit {
        DelayLimit::Off => Err(Failure::Unsupported),
        DelayLimit::Most(Some(most)) if after > most => Err(Failure::TooLong { most: Some(most) }),
        DelayLimit::Most(_) => Ok(()),
    }
}

/// What is known of a device when it comes to media keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct DeviceTrust {
    pub cross_signed: bool,
    /// We verified its user at some time.
    pub user_verified: bool,
    /// We verified its user, whose identity is another one since.
    pub violation: bool,
}

/// Whether media keys go to a device and are taken from it (diddy-core/src/call.rs).
pub(super) fn may_exchange(trust: KeyTrust, device: DeviceTrust) -> bool {
    if device.violation {
        false
    } else if device.cross_signed {
        true
    } else {
        trust == KeyTrust::AllDevices && !device.user_verified
    }
}

/// The device that a key message came from, if the key may be taken. `user_verified` is whether
/// we ever verified the sender.
pub(super) fn key_sender(
    info: Option<&EncryptionInfo>,
    sender: &str,
    user_verified: bool,
    trust: KeyTrust,
) -> Result<String, KeyRefusal> {
    let info = info.ok_or(KeyRefusal::Cleartext)?;
    let (Some(device), true) = (&info.sender_device, info.sender.as_str() == sender) else {
        return Err(KeyRefusal::NotTrusted);
    };
    let mut facts = DeviceTrust {
        user_verified,
        ..DeviceTrust::default()
    };
    match &info.verification_state {
        VerificationState::Verified
        | VerificationState::Unverified(VerificationLevel::UnverifiedIdentity) => {
            facts.cross_signed = true;
        }
        VerificationState::Unverified(VerificationLevel::VerificationViolation) => {
            facts.violation = true;
        }
        VerificationState::Unverified(VerificationLevel::UnsignedDevice) => {}
        // Not to be attributed to a device.
        VerificationState::Unverified(
            VerificationLevel::None(_) | VerificationLevel::MismatchedSender,
        ) => return Err(KeyRefusal::NotTrusted),
    }
    if may_exchange(trust, facts) {
        Ok(device.to_string())
    } else {
        Err(KeyRefusal::NotTrusted)
    }
}

/// An event of the room from its JSON.
pub(super) fn room_event(json: &Value, origin: Origin) -> Option<RoomEvent> {
    let text = |name: &str| json[name].as_str().map(str::to_owned);
    Some(RoomEvent {
        event_id: text("event_id")?,
        sender: text("sender")?,
        event_type: text("type")?,
        state_key: text("state_key"),
        origin_server_ts: json["origin_server_ts"].as_u64().unwrap_or_default(),
        content: json.get("content").cloned().unwrap_or_default(),
        origin,
    })
}

/// Whether a message event is one that a call listens for.
pub(super) fn is_call_message(event_type: &str) -> bool {
    names::DECLINE.is(event_type) || event_type == "m.reaction" || event_type == names::REACTION
}

/// The event that a redaction takes back. Where it says so depends on the room version.
pub(super) fn redacted_by(json: &Value) -> Option<&str> {
    if json["type"] != "m.room.redaction" {
        return None;
    }
    json["content"]["redacts"]
        .as_str()
        .or_else(|| json["redacts"].as_str())
}

/// The last events that were taken back, so that the SDK's sticky events do not bring them back.
#[derive(Debug, Default)]
pub(super) struct Redactions {
    known: HashSet<String>,
    order: VecDeque<String>,
}

const REDACTIONS_KEPT: usize = 1024;

impl Redactions {
    pub fn insert(&mut self, event_id: &str) {
        if !self.known.insert(event_id.to_owned()) {
            return;
        }
        self.order.push_back(event_id.to_owned());
        if self.order.len() > REDACTIONS_KEPT
            && let Some(oldest) = self.order.pop_front()
        {
            self.known.remove(&oldest);
        }
    }

    pub fn contains(&self, event_id: &str) -> bool {
        self.known.contains(event_id)
    }
}

/// Who of the senders counts as joined. `membership` is what the room knows of each: whether they
/// are joined, or nothing. Unknown members are only absent if all members are known.
pub(super) fn joined(
    membership: impl IntoIterator<Item = (String, Option<bool>)>,
    all_members_known: bool,
) -> BTreeSet<String> {
    membership
        .into_iter()
        .filter(|(_, joined)| joined.unwrap_or(!all_members_known))
        .map(|(user, _)| user)
        .collect()
}

/// More media servers than any homeserver names.
const TRANSPORTS_MOST: usize = 16;
const ADDRESS_LIMIT: usize = 2048;

/// The media servers in a list of transports. What does not parse is left out.
pub(super) fn transports(list: &Value) -> Vec<Transport> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry["type"]
                .as_str()
                .is_some_and(|kind| names::LIVEKIT.is(kind))
        })
        .filter_map(|entry| {
            let text = |name: &str| {
                entry[name]
                    .as_str()
                    .filter(|value| !value.is_empty() && value.len() <= ADDRESS_LIMIT)
                    .map(str::to_owned)
            };
            let transport = Transport {
                url: text("url"),
                service_url: text("livekit_service_url"),
                server_name: text("server_name"),
            };
            (transport.url.is_some() || transport.service_url.is_some()).then_some(transport)
        })
        .take(TRANSPORTS_MOST)
        .collect()
}

/// The list of media servers in a `.well-known/matrix/client` file.
pub(super) fn well_known_transports(file: &Value) -> Vec<Transport> {
    ["org.matrix.msc4143.rtc_foci", "m.rtc_foci"]
        .iter()
        .map(|name| transports(&file[*name]))
        .find(|found| !found.is_empty())
        .unwrap_or_default()
}

/// The OpenID token that proves to a token service who we are. Never printed.
pub(super) struct OpenId {
    pub access_token: String,
    pub token_type: String,
    pub matrix_server_name: String,
    pub expires_in: u64,
}

/// The path below a token service and the body to post there, or `None` for a way that does not
/// go to a service.
pub(super) fn service_request<'a>(
    request: &'a TokenRequest,
    room_id: &str,
    user_id: &str,
    device_id: &str,
    openid: &OpenId,
) -> Option<(&'a str, &'static str, Value)> {
    let openid = json!({
        "access_token": openid.access_token,
        "token_type": openid.token_type,
        "matrix_server_name": openid.matrix_server_name,
        "expires_in": openid.expires_in,
    });
    match &request.way {
        TokenWay::Homeserver { .. } => None,
        TokenWay::Service { service } => Some((
            service,
            "get_token",
            json!({
                "room_id": room_id,
                "slot_id": request.slot_id,
                "openid_token": openid,
                "member": {
                    "id": request.member_id,
                    "claimed_user_id": user_id,
                    "claimed_device_id": device_id,
                },
            }),
        )),
        TokenWay::OldService { service } => Some((
            service,
            "sfu/get",
            json!({ "room": room_id, "openid_token": openid, "device_id": device_id }),
        )),
    }
}

/// The token in a service's answer.
pub(super) fn service_token(body: &[u8]) -> Option<Token> {
    let body: Value = serde_json::from_slice(body).ok()?;
    let text = |name: &str| {
        body[name]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    Some(Token {
        url: text("url")?,
        jwt: text("jwt")?,
    })
}

#[cfg(test)]
mod tests;
