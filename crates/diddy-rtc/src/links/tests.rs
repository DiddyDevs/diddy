use super::*;

pub fn member(number: usize, transport: Transport) -> Member {
    Member {
        id: format!("member {number}"),
        user_id: format!("@user{number}:away.example"),
        device_id: Some("DEVICE".to_owned()),
        format: Format::Sticky,
        event_id: String::new(),
        slot_id: String::new(),
        joined_at_ms: u64::try_from(number).unwrap(),
        expires_at_ms: None,
        transports: vec![transport],
        intent: None,
        key_type: "",
    }
}

fn at(seconds: u64) -> Now {
    Now {
        running: Duration::from_secs(seconds),
        wall_ms: 0,
    }
}

fn us() -> DeviceAddress {
    DeviceAddress {
        user_id: "@us:home.example".to_owned(),
        device_id: "PHONE".to_owned(),
    }
}

fn transport(url: &str, service: &str) -> Transport {
    let some = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    Transport {
        url: some(url),
        service_url: some(service),
        server_name: None,
    }
}

fn homeserver(url: &str, server_name: Option<&str>) -> TokenWay {
    TokenWay::Homeserver {
        url: url.to_owned(),
        server_name: server_name.map(str::to_owned),
    }
}

fn old_service(service: &str) -> TokenWay {
    TokenWay::OldService {
        service: service.to_owned(),
    }
}

fn service(service: &str) -> TokenWay {
    TokenWay::Service {
        service: service.to_owned(),
    }
}

fn token(url: &str) -> Result<Reply, Failure> {
    Ok(Reply::Token(Token {
        url: url.to_owned(),
        jwt: String::new(),
    }))
}

/// The token requests among `steps`.
fn asks(steps: &[LinkStep]) -> Vec<(Ask, TokenWay)> {
    let asks = steps.iter().filter_map(|step| match step {
        LinkStep::Token { ask, way } => Some((*ask, way.clone())),
        _ => None,
    });
    asks.collect()
}

fn connects(steps: &[LinkStep]) -> Option<LinkId> {
    steps.iter().find_map(|step| match step {
        LinkStep::Connect { link, .. } => Some(*link),
        _ => None,
    })
}

fn connected(identity: &str, can_publish: bool) -> LinkEvent {
    LinkEvent::Connected {
        identity: identity.to_owned(),
        can_publish,
    }
}

fn closed(refused: bool) -> LinkEvent {
    LinkEvent::Closed {
        refused,
        why: String::new(),
    }
}

/// Our homeserver has named its media servers. With the requests for tokens after that.
fn started(format: Format, home: &[Transport]) -> (Links, Vec<(Ask, TokenWay)>) {
    let (mut links, steps) = Links::new(format, true, us(), at(0));
    let [LinkStep::Transports { ask }] = steps[..] else {
        panic!("{steps:?}");
    };
    let steps = links.answer(ask, Ok(Reply::Transports(home.to_vec())), at(0));
    (links, asks(&steps))
}

const HOME: &str = "wss://home.example";
const JWT: &str = "https://home.example/jwt";

/// On our own media server since second 0.
fn at_home() -> (Links, LinkId) {
    let (mut links, asked) = started(Format::Sticky, &[transport(HOME, "")]);
    let link = connects(&links.answer(asked[0].0, token(HOME), at(0))).unwrap();
    links.event(link, &connected("us", true), at(0));
    (links, link)
}

#[test]
fn we_ask_for_our_token_without_waiting_for_anything() {
    let (links, asked) = started(Format::Sticky, &[transport(HOME, "")]);
    assert_eq!(asked, [(Ask(2), homeserver(HOME, None))]);
    assert_eq!(links.publish_on(), None);
    assert!(links.knows_home());
}

#[test]
fn what_we_publish_goes_with_how_we_got_the_token() {
    let both = transport(HOME, JWT);
    for (format, home, ways, said) in [
        (
            Format::State,
            &both,
            vec![old_service(JWT), homeserver(HOME, None)],
            both.clone(),
        ),
        (
            Format::State,
            &transport(HOME, ""),
            vec![homeserver(HOME, None)],
            transport(HOME, ""),
        ),
        (
            Format::Sticky,
            &both,
            vec![homeserver(HOME, None), old_service(JWT)],
            transport(HOME, ""),
        ),
        (
            Format::Sticky,
            &transport("", JWT),
            vec![old_service(JWT)],
            transport("", JWT),
        ),
    ] {
        let (mut links, mut asked) = started(format, std::slice::from_ref(home));
        assert_eq!(links.transport(), Some(said));
        for way in ways {
            assert_eq!(asked[0].1, way);
            asked = asks(&links.answer(asked[0].0, Err(Failure::Unsupported), at(0)));
        }
        assert_eq!(links.ended(), Some(EndReason::Unsupported));
    }
    // An old homeserver: only the service gives us a token, and a name that goes with it.
    let (mut links, asked) = started(Format::Sticky, &[both]);
    links.answer(asked[0].0, Err(Failure::Unsupported), at(0));
    assert_eq!(links.transport(), Some(transport("", JWT)));
}

#[test]
fn the_first_transport_that_can_be_used_is_ours() {
    let (_, asked) = started(
        Format::Sticky,
        &[
            transport("ws://home.example", "http://home.example"),
            transport(HOME, "http://home.example"),
            transport("wss://second.example", ""),
        ],
    );
    assert_eq!(asked[0].1, homeserver(HOME, None));
}

#[test]
fn another_server_is_asked_for_in_the_order_of_the_protocol() {
    let (mut links, _) = at_home();
    let there = transport("wss://away.example", "https://away.example/jwt");
    let steps = links.members(&[member(1, there)], at(1));
    let mut asked = asks(&steps);
    assert_eq!(
        asked[0].1,
        homeserver("wss://away.example", Some("away.example"))
    );
    let mut refused = links.clone();

    for way in [
        service("https://away.example/jwt"),
        old_service("https://away.example/jwt"),
    ] {
        asked = asks(&links.answer(asked[0].0, Err(Failure::Unsupported), at(1)));
        assert_eq!(asked[0].1, way);
    }
    let steps = links.answer(asked[0].0, token("wss://away.example/"), at(1));
    assert!(connects(&steps).is_some());

    // Nobody but our homeserver is asked if it can do it and did not want to.
    let no = Err(Failure::Forbidden(String::new()));
    assert_eq!(refused.answer(Ask(3), no, at(1)), []);
    assert_eq!(refused.ended(), None);
    assert_eq!(asks(&refused.time(at(2))).len(), 1);
}

#[test]
fn a_service_cannot_send_us_somewhere_else() {
    let (mut links, _) = at_home();
    let there = transport("wss://away.example", "https://evil.example");
    links.members(&[member(1, there)], at(1));
    links.answer(Ask(3), Err(Failure::Unsupported), at(1));
    let steps = links.answer(Ask(4), token("wss://evil.example"), at(1));
    assert_eq!(connects(&steps), None);
    let steps = links.answer(Ask(5), token("ws://away.example"), at(1));
    assert_eq!(connects(&steps), None);
}

#[test]
fn names_of_our_own_server_lead_to_it() {
    let (mut links, asked) = started(Format::State, &[transport(HOME, JWT)]);
    let members = [
        member(1, transport("WSS://Home.example:443/", "")),
        member(2, transport("", "https://home.example/jwt/")),
    ];
    assert_eq!(links.members(&members, at(0)), []);
    assert!(connects(&links.answer(asked[0].0, token(HOME), at(0))).is_some());
}

#[test]
fn a_connection_stays_for_a_moment_without_members() {
    let (mut links, home) = at_home();
    let ben = [member(1, transport("wss://away.example", ""))];
    links.members(&ben, at(1));
    let link = connects(&links.answer(Ask(3), token("wss://away.example"), at(1)));
    links.event(link.unwrap(), &connected("us", false), at(1));
    assert_eq!(links.members(&[], at(20)), []);
    assert_eq!(links.members(&ben, at(29)), []);
    assert_eq!(links.members(&[], at(30)), []);
    assert_eq!(links.next_change(), Some(Duration::from_secs(40)));
    let link = link.unwrap();
    assert_eq!(links.time(at(40)), [LinkStep::Disconnect { link }]);
    assert_eq!(links.close(), [LinkStep::Disconnect { link: home }]);
}

#[test]
fn another_server_that_fails_is_tried_again_and_never_ends_the_call() {
    let (mut links, _) = at_home();
    links.members(&[member(1, transport("wss://away.example", ""))], at(0));
    let mut ask = Ask(3);
    let mut now = 0;
    for pause in [1, 2, 4, 8, 16, 30, 30] {
        let refused = Err(Failure::Refused(String::new()));
        assert_eq!(links.answer(ask, refused, at(now)), []);
        now += pause;
        assert_eq!(links.next_change(), Some(Duration::from_secs(now)));
        ask = asks(&links.time(at(now)))[0].0;
    }
    assert_eq!(links.ended(), None);
}

#[test]
fn our_own_server_has_a_minute_to_come_back() {
    let (mut links, link) = at_home();
    links.event(link, &closed(true), at(100));
    assert_eq!(links.ended(), None);
    let mut back = links.clone();
    let asked = asks(&back.time(at(101)));
    let again = connects(&back.answer(asked[0].0, token(HOME), at(101))).unwrap();
    assert_ne!(again, link);
    back.event(again, &connected("us", true), at(102));
    back.time(at(200));
    assert_eq!((back.ended(), back.publish_on()), (None, Some(again)));

    links.time(at(159));
    assert_eq!(links.ended(), None);
    links.time(at(160));
    assert_eq!(links.ended(), Some(EndReason::ConnectionLost));

    let (mut links, link) = at_home();
    links.event(link, &LinkEvent::Reconnecting, at(1));
    assert!(!links.is_up());
    links.event(link, &LinkEvent::Reconnected, at(50));
    links.time(at(70));
    assert_eq!((links.ended(), links.is_up()), (None, true));
}

#[test]
fn our_own_server_that_is_never_there_ends_the_call() {
    let (mut links, asked) = started(Format::Sticky, &[transport(HOME, "")]);
    let mut turned_away = links.clone();
    let mut refused = links.clone();
    links.answer(asked[0].0, Err(Failure::Unreachable(String::new())), at(0));
    links.time(at(29));
    assert_eq!(links.ended(), None);
    links.time(at(30));
    assert_eq!(links.ended(), Some(EndReason::Unreachable));

    let no = Err(Failure::Forbidden(String::new()));
    refused.answer(asked[0].0, no, at(0));
    assert_eq!(refused.ended(), Some(EndReason::Refused));

    let link = connects(&turned_away.answer(asked[0].0, token(HOME), at(0)));
    turned_away.event(link.unwrap(), &closed(true), at(0));
    assert_eq!(turned_away.ended(), Some(EndReason::Refused));
}

#[test]
fn without_a_server_of_our_own_we_are_guests() {
    let (mut links, asked) = started(Format::Sticky, &[]);
    assert_eq!((asked.len(), links.ended()), (0, None));
    let mut alone = links.clone();
    alone.members(&[], at(0));
    assert_eq!(alone.ended(), Some(EndReason::NoMediaServer));

    let ben = [member(1, transport("wss://away.example", ""))];
    let asked = asks(&links.members(&ben, at(0)));
    let link = connects(&links.answer(asked[0].0, token("wss://away.example"), at(0))).unwrap();
    let mut listening = links.clone();
    links.event(link, &connected("us", true), at(0));
    assert_eq!(links.publish_on(), Some(link));
    let mut said = transport("wss://away.example", "");
    said.server_name = Some("away.example".to_owned());
    assert_eq!(links.transport(), Some(said));

    listening.event(link, &connected("us", false), at(0));
    listening.time(at(100));
    assert_eq!((listening.publish_on(), listening.ended()), (None, None));
    assert_eq!(listening.transport(), None);
}

#[test]
fn members_cannot_have_us_connect_everywhere() {
    let (mut links, _) = at_home();
    let members: Vec<_> = (0..100)
        .map(|number| member(number, transport(&format!("wss://{number}.example"), "")))
        .collect();
    assert_eq!(asks(&links.members(&members, at(0))).len(), MOST_SERVERS);
    // Whoever was there first has a place.
    assert_eq!(
        links.servers[1].names,
        BTreeSet::from(["wss://0.example".to_owned()])
    );

    let (mut links, _) = at_home();
    let members: Vec<_> = (0..100)
        .map(|number| {
            let service = format!("https://{number}.example");
            member(number, transport("wss://away.example", &service))
        })
        .collect();
    links.members(&members, at(0));
    assert_eq!(links.servers[1].ways.len(), MOST_WAYS);
}

fn stream(identity: &str, kind: StreamKind, encrypted: bool) -> LinkEvent {
    LinkEvent::Stream {
        identity: identity.to_owned(),
        kind,
        muted: false,
        encrypted,
    }
}

#[test]
fn participants_are_found_wherever_they_are() {
    let (mut links, home) = at_home();
    // Says to be elsewhere, but is on our server.
    let ben = member(1, transport("", "https://away.example"));
    let cleo = member(2, transport(HOME, ""));
    let members = [ben, cleo.clone()];
    links.members(&members, at(0));
    let hashed = identity::candidates(&cleo).remove(0);
    for event in [
        stream("@user1:away.example:DEVICE", StreamKind::Camera, true),
        stream("nobody", StreamKind::Camera, true),
        stream(&hashed, StreamKind::Microphone, true),
        stream(&hashed, StreamKind::Camera, false),
    ] {
        links.event(home, &event, at(0));
    }
    let has = |kind| Stream { kind, muted: false };
    let [ben, cleo] = &links.participants(&members)[..] else {
        panic!("two of them");
    };
    assert!(ben.connected && ben.undecryptable.is_none());
    assert_eq!(ben.streams, [has(StreamKind::Camera)]);
    // What comes unencrypted is not shown.
    assert_eq!(cleo.streams, [has(StreamKind::Microphone)]);
    assert_eq!(cleo.undecryptable, Some(Undecryptable::Cleartext));
    let who = links.member(home, &hashed, &members);
    assert_eq!(who.map(|member| &*member.id), Some("member 2"));

    links.event(home, &LinkEvent::Left { identity: hashed }, at(0));
    assert_eq!(links.participants(&members)[1], Presence::default());
}

/// Any server can let somebody in under any name.
#[test]
fn where_a_member_said_to_be_counts_more() {
    let (mut links, home) = at_home();
    let cleo = member(2, transport(HOME, ""));
    let hashed = identity::candidates(&cleo).remove(0);
    let members = [cleo, member(3, transport("wss://evil.example", ""))];
    links.members(&members, at(0));
    let evil = connects(&links.answer(Ask(3), token("wss://evil.example"), at(0))).unwrap();
    links.event(evil, &connected("us", false), at(0));
    links.event(evil, &stream(&hashed, StreamKind::Camera, false), at(0));
    links.event(home, &stream(&hashed, StreamKind::Microphone, true), at(0));
    let cleo = &links.participants(&members)[0];
    assert_eq!((cleo.streams.len(), cleo.undecryptable), (1, None));
}

#[test]
fn we_are_connected_where_we_publish() {
    let (links, _) = at_home();
    let mut ours = member(0, transport(HOME, "https://home.example"));
    ours.user_id = us().user_id;
    ours.device_id = Some(us().device_id);
    assert!(!links.participants(std::slice::from_ref(&ours))[0].connected);
    let (mut links, link) = at_home();
    links.event(link, &connected("@us:home.example:PHONE", true), at(0));
    assert!(links.participants(&[ours])[0].connected);
}

#[test]
fn addresses_are_compared_in_one_spelling() {
    let same = |url: &str| address(url, SOCKETS);
    let expected = Some("wss://sfu.example/path".to_owned());
    for url in [
        "wss://sfu.example/path",
        "WSS://SFU.example:443/path/",
        "wss://sfu.example/path#x",
    ] {
        assert_eq!(same(url), expected, "{url}");
    }
    assert_eq!(
        same("wss://sfu.example:4430"),
        Some("wss://sfu.example:4430".to_owned())
    );
    assert_eq!(
        same("ws://localhost:7880/"),
        Some("ws://localhost:7880".to_owned())
    );
    assert_eq!(same("ws://[::1]:7880"), Some("ws://[::1]:7880".to_owned()));
    for url in [
        "",
        "wss://",
        "wss:///path",
        "wss://:443",
        "https://sfu.example",
        "ws://sfu.example",
        "ws://localhost.example",
        "ws://localhost\\@sfu.example",
        "wss://user@sfu.example",
        "wss://sfu.example/a b",
        "wss://sfu.exämple",
        &format!("wss://{}", "a".repeat(2000)),
    ] {
        assert_eq!(same(url), None, "{url}");
    }
    assert_eq!(address("http://sfu.example", SERVICES), None);
    assert!(address("http://127.0.0.1:8080", SERVICES).is_some());
}
