use matrix_sdk::deserialized_responses::{AlgorithmInfo, DeviceLinkProblem};
use matrix_sdk::ruma::{owned_device_id, owned_user_id};

use super::*;

fn answer(status: u16, errcode: &str) -> Refusal {
    Refusal {
        status,
        errcode: errcode.to_owned(),
        message: "no".to_owned(),
        retry_after: Some(Duration::from_secs(3)),
        most: Some(Duration::from_secs(9)),
    }
}

#[test]
fn errors_become_failures() {
    let after = Some(Duration::from_secs(3));
    let most = Some(Duration::from_secs(9));
    for errcode in ["M_DELAY_TOO_LARGE", "ORG.MATRIX.MSC4140_DELAY_TOO_LARGE"] {
        assert_eq!(
            failure(answer(400, errcode), false),
            Failure::TooLong { most }
        );
    }
    assert_eq!(
        failure(answer(404, "M_UNRECOGNIZED"), true),
        Failure::Unsupported
    );
    assert_eq!(
        failure(answer(429, "M_LIMIT_EXCEEDED"), false),
        Failure::Limited(after)
    );
    assert_eq!(failure(answer(429, ""), false), Failure::Limited(after));
    assert_eq!(failure(answer(404, "M_NOT_FOUND"), true), Failure::Gone);
    assert_eq!(failure(answer(409, "M_UNKNOWN"), true), Failure::Gone);
    let not_delayed = failure(answer(404, "M_NOT_FOUND"), false);
    assert_eq!(
        not_delayed,
        Failure::Refused("404 M_NOT_FOUND no".to_owned())
    );
    let forbidden = failure(answer(403, "M_FORBIDDEN"), false);
    assert_eq!(
        forbidden,
        Failure::Forbidden("403 M_FORBIDDEN no".to_owned())
    );
    let down = failure(answer(502, "M_UNKNOWN"), false);
    assert_eq!(down, Failure::Unreachable("502 M_UNKNOWN no".to_owned()));
}

#[test]
fn an_answer_of_a_token_service_is_read_without_trusting_it() {
    let read = refusal(
        429,
        br#"{"errcode":"M_LIMIT_EXCEEDED","retry_after_ms":1500}"#,
        None,
    );
    assert_eq!(read.errcode, "M_LIMIT_EXCEEDED");
    assert_eq!(read.retry_after, Some(Duration::from_millis(1500)));
    let read = refusal(503, b"<html>", Some("7"));
    assert_eq!(read.errcode, "");
    assert_eq!(read.retry_after, Some(Duration::from_secs(7)));
}

#[test]
fn delayed_events_follow_the_capability() {
    let second = Duration::from_secs(1);
    assert_eq!(delay_limit(None), DelayLimit::Most(None));
    for off in [
        json!({"max_delay_ms": 0}),
        json!({"max_scheduled": 0, "max_delay_ms": 5}),
    ] {
        assert_eq!(delay_limit(Some(&off)), DelayLimit::Off);
        assert_eq!(
            check_delay(DelayLimit::Off, second),
            Err(Failure::Unsupported)
        );
    }
    let limit = delay_limit(Some(&json!({"max_delay_ms": 1000, "max_scheduled": 5})));
    assert_eq!(check_delay(limit, second), Ok(()));
    let too_long = Err(Failure::TooLong { most: Some(second) });
    assert_eq!(check_delay(limit, second * 2), too_long);
}

#[test]
fn keys_go_to_whom_the_setting_says() {
    let device = |cross_signed, user_verified, violation| DeviceTrust {
        cross_signed,
        user_verified,
        violation,
    };
    let cases = [
        // cross-signed, verified user, changed identity: all devices, verified only
        (device(true, false, false), true, true),
        (device(true, true, false), true, true),
        (device(false, false, false), true, false),
        (device(false, true, false), false, false),
        (device(true, true, true), false, false),
        (device(false, true, true), false, false),
    ];
    for (facts, all, verified) in cases {
        assert_eq!(may_exchange(KeyTrust::AllDevices, facts), all, "{facts:?}");
        assert_eq!(
            may_exchange(KeyTrust::VerifiedOnly, facts),
            verified,
            "{facts:?}"
        );
    }
}

fn info(state: VerificationState) -> EncryptionInfo {
    EncryptionInfo {
        sender: owned_user_id!("@a:x"),
        sender_device: Some(owned_device_id!("D")),
        forwarder: None,
        algorithm_info: AlgorithmInfo::OlmV1Curve25519AesSha2 {
            curve25519_public_key_base64: String::new(),
        },
        verification_state: state,
    }
}

#[test]
fn a_key_is_taken_from_the_device_that_encrypted_it() {
    use VerificationLevel as Level;
    let ok = Ok("D".to_owned());
    let not = Err(KeyRefusal::NotTrusted);
    let all = KeyTrust::AllDevices;
    let take = |level: Option<Level>, user_verified, trust| {
        let state = level.map_or(VerificationState::Verified, VerificationState::Unverified);
        key_sender(Some(&info(state)), "@a:x", user_verified, trust)
    };
    assert_eq!(
        key_sender(None, "@a:x", false, all),
        Err(KeyRefusal::Cleartext)
    );
    let other = info(VerificationState::Verified);
    assert_eq!(key_sender(Some(&other), "@b:x", false, all), not);
    let mut unknown = info(VerificationState::Verified);
    unknown.sender_device = None;
    assert_eq!(key_sender(Some(&unknown), "@a:x", false, all), not);
    assert_eq!(take(None, true, KeyTrust::VerifiedOnly), ok);
    assert_eq!(
        take(
            Some(Level::UnverifiedIdentity),
            false,
            KeyTrust::VerifiedOnly
        ),
        ok
    );
    assert_eq!(take(Some(Level::VerificationViolation), true, all), not);
    assert_eq!(take(Some(Level::UnsignedDevice), false, all), ok);
    assert_eq!(take(Some(Level::UnsignedDevice), true, all), not);
    assert_eq!(
        take(Some(Level::UnsignedDevice), false, KeyTrust::VerifiedOnly),
        not
    );
    let missing = Level::None(DeviceLinkProblem::MissingDevice);
    assert_eq!(take(Some(missing), false, all), not);
    assert_eq!(take(Some(Level::MismatchedSender), false, all), not);
}

#[test]
fn only_call_messages_and_redactions_are_picked_out() {
    for wanted in [
        "m.reaction",
        names::REACTION,
        names::DECLINE.send,
        names::DECLINE.also,
    ] {
        assert!(is_call_message(wanted));
    }
    assert!(!is_call_message("m.room.message"));
    let new = json!({"type": "m.room.redaction", "content": {"redacts": "$a"}});
    let old = json!({"type": "m.room.redaction", "content": {}, "redacts": "$b"});
    assert_eq!(redacted_by(&new), Some("$a"));
    assert_eq!(redacted_by(&old), Some("$b"));
    assert_eq!(
        redacted_by(&json!({"type": "m.room.message", "redacts": "$b"})),
        None
    );
}

#[test]
fn an_event_needs_an_id_a_sender_and_a_type() {
    let json = json!({"event_id": "$a", "sender": "@a:x", "type": "t", "state_key": ""});
    let event = room_event(&json, Origin::Cleartext).unwrap();
    assert_eq!(event.state_key.as_deref(), Some(""));
    assert!(event.content.is_null());
    assert_eq!(
        room_event(&json!({"sender": "@a:x", "type": "t"}), Origin::Cleartext),
        None
    );
}

#[test]
fn the_oldest_redactions_make_way() {
    let mut redactions = Redactions::default();
    for i in 0..=REDACTIONS_KEPT {
        redactions.insert(&i.to_string());
        redactions.insert(&i.to_string());
    }
    assert!(!redactions.contains("0"));
    assert!(redactions.contains("1"));
}

#[test]
fn who_left_is_not_joined_and_who_is_unknown_may_be() {
    let membership = || {
        [("in", Some(true)), ("left", Some(false)), ("unknown", None)]
            .map(|(user, joined)| (user.to_owned(), joined))
    };
    let lazy: Vec<_> = joined(membership(), false).into_iter().collect();
    assert_eq!(lazy, ["in", "unknown"]);
    let all: Vec<_> = joined(membership(), true).into_iter().collect();
    assert_eq!(all, ["in"]);
}

#[test]
fn a_transport_that_does_not_parse_leaves_the_others() {
    let list = json!([
        {"type": "m.livekit"},
        {"type": "other", "url": "wss://a"},
        7,
        {"type": "m.livekit", "url": "wss://b", "server_name": "x"},
        {"type": "livekit", "livekit_service_url": "https://c", "url": 4},
    ]);
    let found = transports(&list);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].url.as_deref(), Some("wss://b"));
    assert_eq!(found[0].server_name.as_deref(), Some("x"));
    assert_eq!(found[1].url, None);
    assert_eq!(found[1].service_url.as_deref(), Some("https://c"));
    assert_eq!(transports(&Value::Null), []);
    let file = json!({"m.rtc_foci": [{"type": "livekit", "livekit_service_url": "https://c"}]});
    assert_eq!(well_known_transports(&file).len(), 1);
}

#[test]
fn each_service_gets_the_body_it_knows() {
    let openid = OpenId {
        access_token: "secret".to_owned(),
        token_type: "Bearer".to_owned(),
        matrix_server_name: "x".to_owned(),
        expires_in: 60,
    };
    let request = |way| TokenRequest {
        way,
        slot_id: "m.call#ROOM".to_owned(),
        member_id: "me".to_owned(),
    };
    let service = "https://s".to_owned();
    let new = request(TokenWay::Service {
        service: service.clone(),
    });
    let (_, path, body) = service_request(&new, "!r", "@a:x", "D", &openid).unwrap();
    assert_eq!(path, "get_token");
    assert_eq!(body["member"]["claimed_device_id"], "D");
    assert_eq!(body["openid_token"]["access_token"], "secret");
    let old = request(TokenWay::OldService { service });
    let (_, path, body) = service_request(&old, "!r", "@a:x", "D", &openid).unwrap();
    assert_eq!((path, &body["room"]), ("sfu/get", &json!("!r")));
    let home = request(TokenWay::Homeserver {
        url: "wss://s".to_owned(),
        server_name: None,
    });
    assert!(service_request(&home, "!r", "@a:x", "D", &openid).is_none());
    assert_eq!(service_token(br#"{"url":"wss://s","jwt":""}"#), None);
    assert!(service_token(br#"{"url":"wss://s","jwt":"j"}"#).is_some());
}
