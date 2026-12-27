use super::*;
use crate::port::Transport;

fn at(seconds: u64) -> Now {
    at_ms(seconds * 1000)
}

fn at_ms(millis: u64) -> Now {
    Now {
        running: Duration::from_millis(millis),
        wall_ms: millis,
    }
}

fn device(user_id: &str, device_id: &str) -> DeviceAddress {
    DeviceAddress {
        user_id: user_id.to_owned(),
        device_id: device_id.to_owned(),
    }
}

fn us() -> Us {
    Us {
        room_id: "!room:example.com".to_owned(),
        member_id: "our-id".to_owned(),
        device: device("@us:example.com", "PHONE"),
    }
}

fn key(number: u32) -> MediaKey {
    let first = number.to_le_bytes()[0];
    MediaKey((0..32).map(|byte| first.wrapping_add(byte)).collect())
}

fn member(user_id: &str, device_id: &str) -> Member {
    Member {
        id: format!("{user_id}'s"),
        user_id: user_id.to_owned(),
        device_id: Some(device_id.to_owned()),
        format: Format::Sticky,
        event_id: String::new(),
        slot_id: String::new(),
        joined_at_ms: 5,
        expires_at_ms: None,
        transports: vec![Transport {
            url: None,
            service_url: Some("https://example.com".to_owned()),
            server_name: None,
        }],
        intent: None,
        key_type: names::KEY,
    }
}

fn ours() -> OurKeys {
    let mut ours = OurKeys::new(true, us(), key, at(0));
    ours.identities(BTreeSet::from(["us".to_owned()]));
    ours
}

/// To whom each message goes, and the index of the key in it.
fn sends(steps: &[KeyStep]) -> Vec<(SendId, u8, Vec<&str>)> {
    let sends = steps.iter().filter_map(|step| match step {
        KeyStep::Send {
            id, content, to, ..
        } => {
            let (index, _) = read_key(&content.0).expect("a key");
            Some((*id, index, to.iter().map(|to| &*to.user_id).collect()))
        }
        _ => None,
    });
    sends.collect()
}

fn used(steps: &[KeyStep]) -> Option<u8> {
    steps.iter().find_map(|step| match step {
        KeyStep::Use { index, .. } => Some(*index),
        _ => None,
    })
}

fn delivered() -> Result<Reply, Failure> {
    Ok(Reply::Delivered { failed: Vec::new() })
}

/// Sends the key and has all of it arrive.
fn settle(keys: &mut OurKeys, members: &[Member], now: Now) {
    let steps = keys.members(members, now);
    for (id, ..) in sends(&steps) {
        keys.answer(id, delivered(), now);
    }
}

#[test]
fn the_first_key_is_used_at_once_and_sent_to_all() {
    let mut keys = OurKeys::new(true, us(), key, at(0));
    let steps = keys.identities(BTreeSet::from(["us".to_owned()]));
    let identity = "us".to_owned();
    assert_eq!(
        steps,
        [
            KeyStep::Set {
                identity: identity.clone(),
                index: 0,
                key: key(0)
            },
            KeyStep::Use { identity, index: 0 },
        ]
    );
    // Another device of ours is one like any other.
    let members = [
        member("@ava:example.com", "A"),
        member("@us:example.com", "PHONE"),
        member("@us:example.com", "LAPTOP"),
    ];
    let steps = keys.members(&members, at(0));
    assert_eq!(
        sends(&steps),
        [(SendId(1), 0, vec!["@ava:example.com", "@us:example.com"])]
    );
    assert!(!keys.is_ready());
    keys.answer(SendId(1), delivered(), at(1));
    assert!(keys.is_ready());
}

#[test]
fn we_wait_two_seconds_at_most_for_the_first_key() {
    let mut keys = ours();
    keys.members(&[member("@ava:example.com", "A")], at(0));
    assert_eq!(keys.next_change(), Some(Duration::from_secs(2)));
    keys.time(at_ms(1999));
    assert!(!keys.is_ready());
    keys.time(at(2));
    assert!(keys.is_ready());
}

#[test]
fn a_call_without_encryption_has_no_keys() {
    let mut keys = OurKeys::new(false, us(), |_| panic!("no key is made"), at(0));
    assert_eq!(keys.identities(BTreeSet::from(["us".to_owned()])), []);
    let ava = member("@ava:example.com", "A");
    assert_eq!(keys.members(std::slice::from_ref(&ava), at(0)), []);
    assert!(keys.is_ready());
    assert_eq!(keys.next_change(), None);

    let mut theirs = TheirKeys::new(false, us());
    theirs.members(&[ava], at(0));
    let message = message(content("AAECAwQFBgcICQoLDA0ODw"));
    assert_eq!(theirs.receive(&message, at(0)), []);
}

#[test]
fn a_newcomer_gets_the_key_or_a_new_one_by_its_age() {
    let ava = member("@ava:example.com", "A");
    let ben = member("@ben:example.com", "B");
    let mut keys = ours();
    settle(&mut keys, std::slice::from_ref(&ava), at(0));
    let both = [ava, ben];

    let steps = keys.clone().members(&both, at_ms(9_999));
    assert_eq!(sends(&steps), [(SendId(2), 0, vec!["@ben:example.com"])]);

    let steps = keys.members(&both, at_ms(10_000));
    let everybody = vec!["@ava:example.com", "@ben:example.com"];
    assert_eq!(sends(&steps), [(SendId(2), 1, everybody)]);
    assert_eq!(used(&steps), None);
    keys.answer(SendId(2), delivered(), at(11));
    assert_eq!(keys.next_change(), Some(Duration::from_secs(16)));
    assert_eq!(used(&keys.time(at(16))), Some(1));
}

/// Otherwise the one who picks up hears nothing for the first five seconds.
#[test]
fn the_first_to_join_somebody_who_waited_alone_hears_them_at_once() {
    let mut keys = ours();
    settle(&mut keys, &[], at(0));
    let steps = keys.members(&[member("@ava:example.com", "A")], at(30));
    assert_eq!(sends(&steps), [(SendId(1), 1, vec!["@ava:example.com"])]);
    assert_eq!(used(&keys.answer(SendId(1), delivered(), at(30))), Some(1));
}

/// Nothing but the clock moves us on to the new key.
#[test]
fn after_somebody_left_during_a_rollout_time_alone_changes_the_key_we_use() {
    let ava = member("@ava:example.com", "A");
    let ben = member("@ben:example.com", "B");
    let cleo = member("@cleo:example.com", "C");
    let mut keys = ours();
    settle(&mut keys, &[ava.clone(), ben.clone(), cleo], at(0));
    // Cleo leaves, which starts a rollout, and Ben leaves during it.
    settle(&mut keys, &[ava.clone(), ben], at(20));
    let steps = keys.members(&[ava], at(22));
    assert_eq!(sends(&steps), []);

    let mut used_at = Vec::new();
    while let Some(next) = keys.next_change() {
        let now = at_ms(u64::try_from(next.as_millis()).unwrap());
        let steps = keys.time(now);
        used_at.extend(used(&steps).map(|index| (next.as_secs(), index)));
        for (id, index, to) in sends(&steps) {
            // The one that Ben does not have.
            assert_eq!((index, to), (2, vec!["@ava:example.com"]));
            keys.answer(id, delivered(), now);
        }
    }
    assert_eq!(used_at, [(25, 1), (30, 2)]);
}

#[test]
fn a_device_that_did_not_get_the_key_gets_it_again() {
    let ava = member("@ava:example.com", "A");
    let ben = member("@ben:example.com", "B");
    let mut keys = ours();
    keys.members(&[ava, ben], at(0));
    let failed = vec![device("@ben:example.com", "B")];
    keys.answer(SendId(1), Ok(Reply::Delivered { failed }), at(0));
    let steps = keys.time(at(1));
    assert_eq!(sends(&steps), [(SendId(2), 0, vec!["@ben:example.com"])]);
    let unreachable = Err(Failure::Unreachable(String::new()));
    keys.answer(SendId(2), unreachable, at(1));
    assert_eq!(sends(&keys.time(at(2))), []);
    assert_eq!(sends(&keys.time(at(3))).len(), 1);
}

#[test]
fn a_key_that_cannot_be_sent_is_used_all_the_same() {
    let ava = member("@ava:example.com", "A");
    let ben = member("@ben:example.com", "B");
    let mut keys = ours();
    settle(&mut keys, &[ava.clone(), ben], at(0));
    keys.members(&[ava], at(20));
    assert_eq!(keys.next_change(), Some(Duration::from_secs(30)));
    assert_eq!(used(&keys.time(at(30))), None);
    assert_eq!(used(&keys.time(at(35))), Some(1));
}

#[test]
fn a_refresh_is_not_a_new_join_but_a_new_join_is() {
    let mut keys = ours();
    let mut ava = member("@ava:example.com", "A");
    settle(&mut keys, std::slice::from_ref(&ava), at(0));
    // The event of a sticky membership is a new one each time.
    ava.joined_at_ms += 1;
    assert_eq!(keys.members(std::slice::from_ref(&ava), at(1)), []);
    ava.id = "another".to_owned();
    assert_eq!(sends(&keys.members(&[ava], at(2))).len(), 1);

    let mut keys = ours();
    let mut ben = member("@ben:example.com", "B");
    ben.format = Format::State;
    settle(&mut keys, std::slice::from_ref(&ben), at(0));
    ben.joined_at_ms += 1;
    assert_eq!(sends(&keys.members(&[ben], at(1))).len(), 1);
}

#[test]
fn keys_for_both_formats_look_as_in_the_protocol() {
    let ava = member("@ava:example.com", "A");
    let mut ben = member("@ben:example.com", "B");
    ben.key_type = names::STATE_KEY;
    let steps = ours().members(&[ava, ben], at(0));
    let contents: BTreeMap<_, _> = steps
        .into_iter()
        .filter_map(|step| match step {
            KeyStep::Send {
                event_type,
                content,
                ..
            } => Some((event_type, content.0)),
            _ => None,
        })
        .collect();
    let media_key = json!({
        "index": 0,
        "key": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
    });
    assert_eq!(
        contents[names::KEY],
        json!({
            "room_id": "!room:example.com",
            "member_id": "our-id",
            "media_key": media_key,
            "member": { "claimed_device_id": "PHONE" },
        })
    );
    assert_eq!(
        contents[names::STATE_KEY],
        json!({
            "room_id": "!room:example.com",
            "member_id": "our-id",
            "media_key": media_key,
            "keys": media_key,
            "member": { "id": "our-id", "claimed_device_id": "PHONE" },
        })
    );
}

#[test]
fn the_index_starts_over_after_255() {
    let key = |number| Key {
        number,
        key: key(number),
        made_at: Duration::ZERO,
    };
    assert_eq!(
        [255, 256, 257].map(|number| key(number).index()),
        [255, 0, 1]
    );
}

#[test]
fn an_identity_that_is_known_later_gets_both_keys_during_a_rollout() {
    let ava = member("@ava:example.com", "A");
    let ben = member("@ben:example.com", "B");
    let mut keys = ours();
    settle(&mut keys, &[ava.clone(), ben], at(0));
    settle(&mut keys, &[ava], at(1));
    let steps = keys.identities(BTreeSet::from(["us".to_owned(), "real".to_owned()]));
    let indices = steps.iter().map(|step| match step {
        KeyStep::Set {
            identity, index, ..
        } => (&**identity, "set", *index),
        KeyStep::Use { identity, index } => (&**identity, "use", *index),
        KeyStep::Send { .. } => panic!("nothing to send"),
    });
    assert_eq!(
        indices.collect::<Vec<_>>(),
        [("real", "set", 1), ("real", "set", 0), ("real", "use", 0)]
    );
}

fn content(key: &str) -> Value {
    json!({
        "room_id": "!room:example.com",
        "member_id": "@ava:example.com's",
        "media_key": { "index": 3, "key": key },
    })
}

fn message(content: Value) -> KeyMessage {
    KeyMessage {
        sender: "@ava:example.com".to_owned(),
        from: Ok("A".to_owned()),
        content: SecretContent(content),
    }
}

fn set(index: u8, key: Vec<u8>) -> Output {
    Output::SetKey {
        identity: "@ava:example.com:A".to_owned(),
        index,
        key: MediaKey(key),
    }
}

fn with_ava() -> TheirKeys {
    let mut theirs = TheirKeys::new(true, us());
    theirs.members(&[member("@ava:example.com", "A")], at(0));
    theirs
}

#[test]
fn keys_are_read_in_every_spelling() {
    let bytes = vec![0xff; 32];
    for key in [
        "//////////////////////////////////////////8",
        "//////////////////////////////////////////8=",
        "__________________________________________8",
        "__________________________________________8=",
    ] {
        let steps = with_ava().receive(&message(content(key)), at(0));
        assert_eq!(steps[0], set(3, bytes.clone()), "{key}");
        assert_eq!(steps[1], key_taken("@ava:example.com's".to_owned()));
    }
}

#[test]
fn an_older_client_names_the_key_and_itself_differently() {
    let mut old = content("AAECAwQFBgcICQoLDA0ODw");
    old["keys"] = old["media_key"].take();
    old["member"] = json!({ "id": old["member_id"].take() });
    let steps = with_ava().receive(&message(old), at(0));
    assert_eq!(steps[0], set(3, (0..16).collect()));

    let mut state = member("@ava:example.com", "A");
    state.id = "@ava:example.com:A".to_owned();
    let mut theirs = TheirKeys::new(true, us());
    theirs.members(&[state], at(0));
    let mut nameless = content("AAECAwQFBgcICQoLDA0ODw");
    nameless["member_id"].take();
    assert_eq!(theirs.receive(&message(nameless), at(0)).len(), 2);
}

#[test]
fn what_is_no_key_is_passed_over() {
    let mut broken = vec![
        json!(null),
        json!([]),
        content("AAECAwQFBgcICQoLDA0O"),
        content("no base64 at all, but long enough"),
        content(&"A".repeat(100_000)),
    ];
    for (field, value) in [
        ("room_id", json!("!other:example.com")),
        ("room_id", json!(null)),
        ("member_id", json!("x".repeat(2000))),
        ("media_key", json!("AAECAwQFBgcICQoLDA0ODw")),
        (
            "media_key",
            json!({ "index": 256, "key": "AAECAwQFBgcICQoLDA0ODw" }),
        ),
        (
            "media_key",
            json!({ "index": -1, "key": "AAECAwQFBgcICQoLDA0ODw" }),
        ),
        ("media_key", json!({ "key": "AAECAwQFBgcICQoLDA0ODw" })),
    ] {
        let mut content = content("AAECAwQFBgcICQoLDA0ODw");
        content[field] = value;
        broken.push(content);
    }
    for content in broken {
        let mut theirs = with_ava();
        assert_eq!(
            theirs.receive(&message(content.clone()), at(0)),
            [],
            "{content}"
        );
        assert!(theirs.early.is_empty());
    }
}

#[test]
fn refused_keys_are_told_but_do_not_disturb_somebody_who_is_heard() {
    let refused = |why| [key_refused("@ava:example.com's", why)];
    let good = message(content("AAECAwQFBgcICQoLDA0ODw"));
    let mut forged = good.clone();
    forged.sender = "@mallory:example.com".to_owned();
    let mut theirs = with_ava();
    assert_eq!(
        theirs.receive(&forged, at(0)),
        refused(KeyRefusal::NotTheirs)
    );
    assert_eq!(theirs.receive(&good, at(0)).len(), 2);
    assert_eq!(theirs.receive(&forged, at(0)), []);

    let mut unsigned = good.clone();
    unsigned.from = Err(KeyRefusal::NotTrusted);
    assert_eq!(
        theirs.receive(&unsigned, at(0)),
        refused(KeyRefusal::NotTrusted)
    );

    // Why somebody is not heard is known even if the key came before them.
    let mut theirs = TheirKeys::new(true, us());
    assert_eq!(theirs.receive(&unsigned, at(0)), []);
    let steps = theirs.members(&[member("@ava:example.com", "A")], at(1));
    assert_eq!(steps, refused(KeyRefusal::NotTrusted));
}

#[test]
fn a_key_is_set_for_every_identity_and_for_new_ones() {
    let mut ava = member("@ava:example.com", "A");
    let mut theirs = with_ava();
    theirs.receive(&message(content("AAECAwQFBgcICQoLDA0ODw")), at(0));
    assert_eq!(theirs.members(std::slice::from_ref(&ava), at(0)), []);
    ava.transports[0].url = Some("wss://example.com".to_owned());
    let steps = theirs.members(std::slice::from_ref(&ava), at(0));
    let [
        Output::SetKey {
            identity, index: 3, ..
        },
    ] = &steps[..]
    else {
        panic!("{steps:?}");
    };
    assert!(identity::candidates(&ava).contains(identity));
}

#[test]
fn keys_that_wait_are_limited_in_number_and_time() {
    let from = |user: &str, index: u8| {
        let mut content = content("AAECAwQFBgcICQoLDA0ODw");
        content["media_key"]["index"] = json!(index);
        content["member_id"] = json!(format!("{user}'s"));
        let mut message = message(content);
        message.sender = user.to_owned();
        message
    };
    let mut theirs = TheirKeys::new(true, us());
    theirs.receive(&from("@ava:example.com", 0), at(0));
    for device in 0..100 {
        for index in 0..20 {
            let mut flood = from("@mallory:example.com", index);
            flood.from = Ok(device.to_string());
            theirs.receive(&flood, at(1));
        }
    }
    assert_eq!(theirs.early.len(), EARLY_IN_ALL);
    let mut in_time = theirs.clone();
    let ava = [member("@ava:example.com", "A")];
    assert_eq!(in_time.members(&ava, at(119)).len(), 2);
    assert_eq!(theirs.next_change(), Some(EARLY_KEPT));
    assert_eq!(theirs.members(&ava, at(120)), []);
}

#[test]
fn keys_are_not_printed() {
    let mut keys = ours();
    let steps = keys.members(&[member("@ava:example.com", "A")], at(0));
    let mut theirs = with_ava();
    let taken = theirs.receive(&message(content("AAECAwQFBgcICQoLDA0ODw")), at(0));
    let printed = format!("{keys:?}{steps:?}{theirs:?}{taken:?}");
    assert!(!printed.contains("AAECAw") && !printed.contains("[0, 1, 2"));
}
