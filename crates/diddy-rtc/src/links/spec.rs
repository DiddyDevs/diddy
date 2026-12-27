//! Our connections while members come and go, tokens and connections fail, and one server is
//! known by several names.

use diddy_spec::{Model, Rule, check};

use super::*;

const HOME: &str = "wss://home.example";
const HOME_SERVICE: &str = "https://home.example/jwt";
const AWAY: &str = "wss://away.example";
const AWAY_SERVICE: &str = "https://away.example/jwt";

type Names = (Option<&'static str>, Option<&'static str>);

struct Call {
    format: Format,
    home: Option<Names>,
    /// Where the other members are, and what they call it.
    others: Vec<(&'static str, Names)>,
    moves: u8,
    failures: u8,
    drops: u8,
}

#[derive(Clone, Debug)]
struct Open {
    link: LinkId,
    server: String,
    by_homeserver: bool,
    is_up: bool,
}

#[derive(Clone, Debug)]
struct State {
    links: Links,
    now: Duration,
    asked: Vec<(Ask, Option<TokenWay>)>,
    /// How the last token for each server was got.
    ways: BTreeMap<String, bool>,
    open: Vec<Open>,
    is_in: Vec<bool>,
    moves: u8,
    failures: u8,
    drops: u8,
    /// Some way to a token does not exist.
    denied: bool,
    closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fate {
    Works,
    Unreachable,
    Unsupported,
}

#[derive(Clone, Debug)]
enum Action {
    Answer(usize, Fate),
    Up(usize),
    Drop(usize),
    Move(usize),
    Clock,
    Close,
}

fn transport((url, service_url): Names) -> Transport {
    Transport {
        url: url.map(str::to_owned),
        service_url: service_url.map(str::to_owned),
        server_name: None,
    }
}

fn us() -> DeviceAddress {
    DeviceAddress {
        user_id: "@us:home.example".to_owned(),
        device_id: "PHONE".to_owned(),
    }
}

fn at(now: Duration) -> Now {
    Now {
        running: now,
        wall_ms: 0,
    }
}

/// The media server that a way leads to.
fn leads_to(way: &TokenWay) -> &str {
    match way {
        TokenWay::Homeserver { url, .. } => url,
        TokenWay::Service { service } | TokenWay::OldService { service } => {
            if service == HOME_SERVICE { HOME } else { AWAY }
        }
    }
}

fn follow(s: &mut State, steps: Vec<LinkStep>) {
    for step in steps {
        match step {
            LinkStep::Transports { ask } => s.asked.push((ask, None)),
            LinkStep::Token { ask, way } => s.asked.push((ask, Some(way))),
            LinkStep::Connect { link, token } => s.open.push(Open {
                link,
                by_homeserver: s.ways[&token.jwt],
                server: token.url,
                is_up: false,
            }),
            LinkStep::Disconnect { link } => s.open.retain(|open| open.link != link),
        }
    }
}

impl Model for Call {
    type State = State;
    type Action = Action;

    fn start(&self) -> State {
        let (links, steps) = Links::new(self.format, true, us(), at(Duration::ZERO));
        let mut state = State {
            links,
            now: Duration::ZERO,
            asked: Vec::new(),
            ways: BTreeMap::new(),
            open: Vec::new(),
            is_in: vec![false; self.others.len()],
            moves: 0,
            failures: 0,
            drops: 0,
            denied: false,
            closed: false,
        };
        follow(&mut state, steps);
        state
    }

    fn actions(&self, s: &State) -> Vec<Action> {
        let mut actions = Vec::new();
        for index in 0..s.asked.len() {
            actions.push(Action::Answer(index, Fate::Works));
            if s.failures < self.failures {
                actions.push(Action::Answer(index, Fate::Unreachable));
                actions.push(Action::Answer(index, Fate::Unsupported));
            }
        }
        for (index, open) in s.open.iter().enumerate() {
            if !open.is_up {
                actions.push(Action::Up(index));
            }
            if s.drops < self.drops {
                actions.push(Action::Drop(index));
            }
        }
        if s.moves < self.moves {
            actions.extend((0..s.is_in.len()).map(Action::Move));
        }
        let quiet = s.asked.is_empty() && s.open.iter().all(|open| open.is_up);
        if quiet && s.links.next_change().is_some() {
            actions.push(Action::Clock);
        }
        if !s.closed {
            actions.push(Action::Close);
        }
        actions
    }

    fn must_happen(&self, action: &Action) -> bool {
        matches!(
            action,
            Action::Answer(_, Fate::Works) | Action::Up(_) | Action::Clock
        )
    }

    fn apply(&self, s: &mut State, action: &Action) {
        let now = at(s.now);
        let steps = match *action {
            Action::Answer(index, fate) => {
                let (ask, way) = s.asked.remove(index);
                s.failures += u8::from(fate != Fate::Works);
                s.denied |= fate == Fate::Unsupported && way.is_some();
                let result = match (fate, way) {
                    (Fate::Unreachable, _) => Err(Failure::Unreachable(String::new())),
                    (Fate::Unsupported, _) => Err(Failure::Unsupported),
                    (Fate::Works, None) => {
                        let home = self.home.map(transport);
                        Ok(Reply::Transports(home.into_iter().collect()))
                    }
                    (Fate::Works, Some(way)) => {
                        let by_homeserver = matches!(way, TokenWay::Homeserver { .. });
                        let jwt = by_homeserver.to_string();
                        s.ways.insert(jwt.clone(), by_homeserver);
                        let url = leads_to(&way).to_owned();
                        Ok(Reply::Token(Token { url, jwt }))
                    }
                };
                s.links.answer(ask, result, now)
            }
            Action::Up(index) => {
                let open = &mut s.open[index];
                open.is_up = true;
                let connected = LinkEvent::Connected {
                    identity: "us".to_owned(),
                    can_publish: true,
                };
                s.links.event(open.link, &connected, now)
            }
            Action::Drop(index) => {
                s.drops += 1;
                let open = s.open.remove(index);
                let closed = LinkEvent::Closed {
                    refused: false,
                    why: String::new(),
                };
                s.links.event(open.link, &closed, now)
            }
            Action::Move(index) => {
                s.moves += 1;
                s.is_in[index] = !s.is_in[index];
                let others = self.others.iter().zip(&s.is_in).enumerate();
                let members: Vec<_> = others
                    .filter(|(_, (_, is_in))| **is_in)
                    .map(|(index, ((_, names), _))| super::tests::member(index, transport(*names)))
                    .collect();
                s.links.members(&members, now)
            }
            Action::Clock => {
                s.now = s.links.next_change().unwrap_or(s.now).max(s.now);
                s.links.time(at(s.now))
            }
            Action::Close => {
                s.closed = true;
                s.links.close()
            }
        };
        follow(s, steps);
    }

    fn rules(&self) -> Vec<Rule<Self>> {
        vec![
            Rule::always(
                "there is one connection to each media server",
                "□ (∀ a ≠ b ∈ open: server(a) ≠ server(b))",
                |_, s: &State| {
                    let servers: BTreeSet<_> = s.open.iter().map(|open| &open.server).collect();
                    servers.len() == s.open.len()
                },
            ),
            Rule::settled(
                "we are where the members are",
                "◇□ (¬closed ⇒ ∀ m: in(m) ⇒ server(m) ∈ open)",
                |model, s: &State| {
                    let mut wanted = model.wanted(s);
                    s.closed || wanted.all(|server| s.open.iter().any(|it| it.server == server))
                },
            ),
            Rule::settled(
                "we are nowhere else",
                "◇□ (open ⊆ {home, guest} ∪ {server(m) | in(m)})",
                |model, s: &State| {
                    s.open.iter().all(|open| {
                        (model.home.is_some() && open.server == HOME)
                            || s.links.guest_at == Some(open.link)
                            || model.wanted(s).any(|server| open.server == server)
                    })
                },
            ),
            Rule::settled(
                "we can publish",
                "◇□ (¬closed ∧ open ≠ ∅ ⇒ publish_on ∈ open ∨ guest ∧ denied)",
                |_, s: &State| {
                    let on = s.links.publish_on();
                    let may_not = s.links.home.is_none() && s.denied;
                    s.closed
                        || s.open.is_empty()
                        || may_not
                        || s.open.iter().any(|open| Some(open.link) == on)
                },
            ),
            Rule::always(
                "others find us where we publish",
                "□ (publish_on = l ⇒ way(l) = way(transport))",
                |_, s: &State| {
                    let on = s.links.publish_on();
                    let Some(open) = s.open.iter().find(|open| Some(open.link) == on) else {
                        return on.is_none();
                    };
                    s.links.transport().is_some_and(|said| {
                        if open.by_homeserver {
                            said.url.is_some()
                        } else {
                            said.service_url.is_some()
                        }
                    })
                },
            ),
            Rule::always(
                "after closing nothing is open",
                "□ (closed ⇒ open = ∅)",
                |_, s: &State| !s.closed || s.open.is_empty(),
            ),
        ]
    }
}

impl Call {
    fn wanted(&self, s: &State) -> impl Iterator<Item = &'static str> {
        let others = self.others.iter().zip(&s.is_in);
        others
            .filter(|(_, is_in)| **is_in)
            .map(|((server, _), _)| *server)
    }
}

#[test]
fn members_name_one_server_in_two_ways() {
    check(&Call {
        format: Format::State,
        home: Some((Some(HOME), Some(HOME_SERVICE))),
        others: vec![
            (AWAY, (Some(AWAY), None)),
            (AWAY, (None, Some(AWAY_SERVICE))),
        ],
        moves: 3,
        failures: 1,
        drops: 1,
    });
}

#[test]
fn somebody_names_our_own_server_in_another_way() {
    check(&Call {
        format: Format::Sticky,
        home: Some((None, Some(HOME_SERVICE))),
        others: vec![
            (HOME, (Some(HOME), None)),
            (AWAY, (None, Some(AWAY_SERVICE))),
        ],
        moves: 2,
        failures: 1,
        drops: 1,
    });
}

#[test]
fn our_homeserver_gives_out_tokens_or_only_its_service_does() {
    check(&Call {
        format: Format::Sticky,
        home: Some((Some(HOME), Some(HOME_SERVICE))),
        others: vec![(HOME, (None, Some(HOME_SERVICE)))],
        moves: 2,
        failures: 2,
        drops: 1,
    });
}

#[test]
fn we_are_guests_on_the_server_of_somebody_else() {
    check(&Call {
        format: Format::Sticky,
        home: None,
        others: vec![
            (AWAY, (Some(AWAY), None)),
            (AWAY, (None, Some(AWAY_SERVICE))),
        ],
        moves: 3,
        failures: 1,
        drops: 1,
    });
}
