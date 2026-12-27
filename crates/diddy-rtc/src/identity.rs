//! Which participant of a media server is which member (PROTOCOL 4.5).

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};

use crate::members::{Format, Member, plain_id};
use crate::names;

/// The longest token that is looked into.
const LONGEST_TOKEN: usize = 64 * 1024;

/// MSC4195's hash: canonical JSON of the strings, SHA-256, base64 without padding.
pub fn hashed(parts: &[&str]) -> String {
    // `serde_json` writes an array of strings canonically: no spaces, only the escapes it must.
    STANDARD_NO_PAD.encode(Sha256::digest(json!(parts).to_string()))
}

/// Every identity `member` may have on a media server, which depends on what it publishes there
/// and how old its client is.
pub fn candidates(member: &Member) -> Vec<String> {
    let has_url = member.transports.iter().any(|t| t.url.is_some());
    let has_service = member.transports.iter().any(|t| t.service_url.is_some());
    // Old clients that use another member's media server name none of their own.
    let none = member.transports.is_empty();
    let mut all = Vec::new();
    if has_url || none {
        all.push(hashed(&[&member.user_id, &member.id]));
    }
    let plain = has_service || (none && member.format == Format::State);
    if let Some(device) = &member.device_id
        && plain
    {
        all.push(plain_id(&member.user_id, device));
        // Sticky members of the older event type hashed the device as well.
        if member.format == Format::Sticky && member.key_type == names::STATE_KEY {
            all.push(hashed(&[&member.user_id, device, &member.id]));
        }
    }
    all
}

/// Who a media server will take us for: the `sub` of its token, whose signature is the
/// server's business.
pub fn own_identity(jwt: &str) -> Option<String> {
    let sub = claims(jwt)?["sub"].as_str()?.to_owned();
    (!sub.is_empty()).then_some(sub)
}

/// Whether the token lets us publish. `None` if it does not say what it grants; LiveKit allows
/// publishing where the grant is silent about it.
pub fn can_publish(jwt: &str) -> Option<bool> {
    let claims = claims(jwt)?;
    let grant = claims["video"].as_object()?;
    match grant.get("canPublish") {
        None => Some(true),
        Some(allowed) => allowed.as_bool(),
    }
}

fn claims(jwt: &str) -> Option<Value> {
    if jwt.len() > LONGEST_TOKEN {
        return None;
    }
    let payload = jwt.split('.').nth(1)?.trim_end_matches('=');
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::Transport;

    const ALICE: &str = "@alice:example.com";

    #[test]
    fn matches_the_vectors() {
        for (parts, expected) in [
            (
                &["!roomid:example.com", "slot1234"][..],
                "O8437W3+jmzMVjoIP3tNwbm+XxHQk2iKpOA7aqw3qSc",
            ),
            (
                &[ALICE, "memberABC"],
                "M3VnsLXrkbxIDINXO64u8PZzFyD9ZYFiQULR2dshWYs",
            ),
            (
                &[ALICE, "2f4c3a1e-8d1b-4c39-9b1f-0a7e6c2d5b10"],
                "HaRsr5rY9z52KIMdxrnPOEeAPIt6HIUgHT3jM32cSPU",
            ),
            (
                &[ALICE, "é\"\\/\u{1}"],
                "2VgJ5WrqSiTcF6sgknuv9owHY4ZAIZN0l3NYgbxIXX8",
            ),
            (
                &[ALICE, "@alice:example.com:DEVICE123"],
                "R3GraH1zZLeqwpdAOP4cr2LmH80XIMCoYcY8Xi95wzI",
            ),
            (
                &[ALICE, "DEVICE123", "memberABC"],
                "J+T45tGruxc+HrUOqJJlyQSV33m728Cme4+vt8/SWrU",
            ),
        ] {
            assert_eq!(hashed(parts), expected, "{parts:?}");
        }
    }

    fn member(format: Format, url: bool, service: bool, key_type: &'static str) -> Member {
        let transport = Transport {
            url: url.then(|| "wss://sfu".into()),
            service_url: service.then(|| "https://jwt".into()),
            server_name: None,
        };
        Member {
            id: "memberABC".into(),
            user_id: ALICE.into(),
            device_id: Some("DEVICE123".into()),
            format,
            event_id: "$e".into(),
            slot_id: names::ROOM_SLOT.into(),
            joined_at_ms: 0,
            expires_at_ms: None,
            transports: (url || service).then_some(transport).into_iter().collect(),
            intent: None,
            key_type,
        }
    }

    #[test]
    fn candidates_follow_what_is_published() {
        let hash = hashed(&[ALICE, "memberABC"]);
        let plain = "@alice:example.com:DEVICE123".to_owned();
        let retired = hashed(&[ALICE, "DEVICE123", "memberABC"]);
        let of = |format, url, service, key| candidates(&member(format, url, service, key));
        use Format::{State, Sticky};
        let (new, old) = (names::KEY, names::STATE_KEY);
        assert_eq!(of(Sticky, true, false, new), std::slice::from_ref(&hash));
        assert_eq!(of(Sticky, false, true, new), std::slice::from_ref(&plain));
        assert_eq!(of(Sticky, true, true, new), [hash.clone(), plain.clone()]);
        assert_eq!(of(Sticky, false, true, old), [plain.clone(), retired]);
        assert_eq!(of(State, true, false, old), std::slice::from_ref(&hash));
        assert_eq!(of(State, false, true, old), std::slice::from_ref(&plain));
        assert_eq!(of(State, false, false, old), [hash.clone(), plain]);
        assert_eq!(of(Sticky, false, false, new), [hash]);
    }

    fn token(claims: &str) -> String {
        format!("header.{}.signature", URL_SAFE_NO_PAD.encode(claims))
    }

    #[test]
    fn reads_the_token() {
        let jwt = token(r#"{"sub":"me","video":{"canPublish":false,"room":"r"}}"#);
        assert_eq!(own_identity(&jwt).as_deref(), Some("me"));
        assert_eq!(can_publish(&jwt), Some(false));
        assert_eq!(can_publish(&token(r#"{"video":{}}"#)), Some(true));
        assert_eq!(can_publish(&token(r#"{"video":{"canPublish":1}}"#)), None);
        assert_eq!(can_publish(&token(r#"{"sub":"me"}"#)), None);
    }

    #[test]
    fn nonsense_is_no_token() {
        for jwt in [
            "",
            "one",
            "a.!!!.c",
            "a.bm90IGpzb24.c",
            &token("[1]"),
            &token(r#"{"sub":5}"#),
            &token(r#"{"sub":""}"#),
            &token(&format!(r#"{{"sub":"{}"}}"#, "x".repeat(LONGEST_TOKEN))),
        ] {
            assert_eq!(own_identity(jwt), None);
            assert_eq!(can_publish(jwt), None);
        }
    }
}
