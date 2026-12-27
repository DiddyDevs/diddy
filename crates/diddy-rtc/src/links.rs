//! Which media servers we are connected to (PROTOCOL.md 4, 9.1 N).
//!
//! Everybody publishes on the media server of their own homeserver, so we connect to our own and
//! to that of each other member, once to each: a second connection to the same one would throw
//! out the first. Members name a server by its address or by the service that gives out its
//! tokens, and which address belongs to a service is only known from its first token.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::identity;
use crate::lifeline::pause;
use crate::media::StreamKind;
use crate::members::{Format, Member};
use crate::port::{
    DeviceAddress, Failure, LinkEvent, LinkId, Now, Reply, Token, TokenWay, Transport,
};
use crate::view::{EndReason, Stream, Undecryptable};

/// Our side has to be up this soon.
pub const UP_WITHIN: Duration = Duration::from_secs(30);
/// Once it was up, it may be away for this long.
pub const BACK_WITHIN: Duration = Duration::from_secs(60);
/// How long a connection stays that no member needs, as memberships flicker.
pub const LINGER: Duration = Duration::from_secs(10);
/// Members choose their server, so somebody could have us connect to any number of them.
const MOST_SERVERS: usize = 32;
/// Ways to a token for one server, for the same reason.
const MOST_WAYS: usize = 8;
const MOST_PEOPLE: usize = 1000;
const LONGEST_ADDRESS: usize = 1024;

/// Names a request for transports or a token until it is answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ask(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkStep {
    /// [`Request::Transports`](crate::port::Request::Transports), answered with
    /// [`Links::answer`].
    Transports { ask: Ask },
    /// [`Request::Token`](crate::port::Request::Token), answered with [`Links::answer`].
    Token { ask: Ask, way: TokenWay },
    /// [`Output::Connect`](crate::port::Output::Connect)
    Connect { link: LinkId, token: Token },
    /// [`Output::Disconnect`](crate::port::Output::Disconnect)
    Disconnect { link: LinkId },
}

/// How somebody is there on the media servers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Presence {
    pub connected: bool,
    pub streams: Vec<Stream>,
    pub undecryptable: Option<Undecryptable>,
}

#[derive(Clone, Debug)]
pub struct Links {
    format: Format,
    encrypted: bool,
    us: DeviceAddress,
    asked: u32,
    linked: u32,
    wake: Option<Duration>,
    list: List,
    list_failures: u32,
    /// The transport of our homeserver, if it has one.
    home: Option<Transport>,
    servers: Vec<Server>,
    members_known: bool,
    /// Where we publish if our homeserver has no media server.
    guest_at: Option<LinkId>,
    began: Duration,
    ever_up: bool,
    down_since: Option<Duration>,
    ended: Option<EndReason>,
    closed: bool,
}

/// The media servers of our homeserver.
#[derive(Clone, Debug, PartialEq, Eq)]
enum List {
    Asking(Ask),
    Waiting { again_at: Duration },
    Known,
}

#[derive(Clone, Debug)]
struct Server {
    /// The addresses of the server and of services known to belong to it. No other has them.
    names: BTreeSet<String>,
    is_home: bool,
    /// All ways to a token, in the order to try them.
    ways: Vec<TokenWay>,
    phase: Phase,
    /// The way tried last.
    way: Option<TokenWay>,
    failures: u32,
    /// Since when no member is there.
    unused_since: Option<Duration>,
    people: BTreeMap<String, Person>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Waiting { until: Duration },
    Asking { ask: Ask, then: Vec<TokenWay> },
    Connecting(LinkId),
    Up(Up),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Up {
    link: LinkId,
    identity: String,
    can_publish: bool,
    interrupted: bool,
}

#[derive(Clone, Debug, Default)]
struct Person {
    streams: BTreeMap<StreamKind, Sent>,
    problem: Option<Undecryptable>,
}

#[derive(Clone, Copy, Debug)]
struct Sent {
    muted: bool,
    encrypted: bool,
}

impl Server {
    fn link(&self) -> Option<LinkId> {
        match &self.phase {
            Phase::Connecting(link) => Some(*link),
            Phase::Up(up) => Some(up.link),
            Phase::Waiting { .. } | Phase::Asking { .. } => None,
        }
    }

    fn up(&self) -> Option<&Up> {
        match &self.phase {
            Phase::Up(up) => Some(up),
            _ => None,
        }
    }

    /// Whether others can tell which participant we are there. The identity that comes with a
    /// token of the newer service is one that nobody looks for any more.
    fn can_be_found(&self) -> bool {
        !matches!(self.way, None | Some(TokenWay::Service { .. }))
    }

    fn has_address(&self) -> bool {
        self.names.iter().any(|name| name.starts_with("ws"))
    }

    fn fail(&mut self, why: Option<&Failure>, now: Duration) {
        self.people.clear();
        self.failures += 1;
        self.phase = Phase::Waiting {
            until: now + pause(self.failures, why),
        };
    }
}

impl Links {
    /// Starts to look for our media server, which nothing else has to be ready for (#1000).
    pub fn new(
        format: Format,
        encrypted: bool,
        us: DeviceAddress,
        now: Now,
    ) -> (Self, Vec<LinkStep>) {
        let ask = Ask(1);
        let links = Self {
            format,
            encrypted,
            us,
            asked: 1,
            linked: 0,
            wake: Some(now.running + UP_WITHIN),
            list: List::Asking(ask),
            list_failures: 0,
            home: None,
            servers: Vec::new(),
            members_known: false,
            guest_at: None,
            began: now.running,
            ever_up: false,
            down_since: None,
            ended: None,
            closed: false,
        };
        (links, vec![LinkStep::Transports { ask }])
    }

    /// Who is in the call now, with or without ourselves.
    pub fn members(&mut self, members: &[Member], now: Now) -> Vec<LinkStep> {
        if self.closed {
            return Vec::new();
        }
        self.members_known = true;
        let mut sorted: Vec<_> = members
            .iter()
            .filter(|member| member.address().as_ref() != Some(&self.us))
            .collect();
        sorted.sort_by_key(|member| (member.joined_at_ms, &member.id));
        let mut wanted: BTreeMap<String, Vec<(Transport, &Member)>> = BTreeMap::new();
        let mut order = Vec::new();
        for member in sorted {
            // They publish on the first one.
            let Some(there) = member.transports.iter().find_map(usable) else {
                continue;
            };
            let Some(name) = names_of(&there).into_iter().next() else {
                continue;
            };
            order.push(name.clone());
            wanted.entry(name).or_default().push((there, member));
        }
        for server in &mut self.servers {
            let mut there: Vec<_> = server
                .names
                .iter()
                .filter_map(|name| wanted.get(name))
                .flatten()
                .collect();
            if there.is_empty() {
                server.unused_since.get_or_insert(now.running);
                continue;
            }
            server.unused_since = None;
            if !server.is_home {
                there.sort_by_key(|(_, member)| (member.joined_at_ms, &member.id));
                server.ways = ways_to(&there, &self.us, self.home.is_some());
                // Services come and go with members, and only the address stays.
                let names = std::mem::take(&mut server.names);
                let has_address = names.iter().any(|name| name.starts_with("ws"));
                server.names = names
                    .into_iter()
                    .filter(|name| {
                        !has_address || name.starts_with("ws") || wanted.contains_key(name)
                    })
                    .collect();
            }
        }
        for name in order {
            let known = self.servers.iter().any(|it| it.names.contains(&name));
            let others = self.servers.iter().filter(|server| !server.is_home);
            if known || others.count() >= MOST_SERVERS {
                continue;
            }
            let there: Vec<_> = wanted.get(&name).into_iter().flatten().collect();
            self.servers.push(Server {
                names: BTreeSet::from([name]),
                is_home: false,
                ways: ways_to(&there, &self.us, self.home.is_some()),
                phase: Phase::Waiting { until: now.running },
                way: None,
                failures: 0,
                unused_since: None,
                people: BTreeMap::new(),
            });
        }
        self.go(now.running)
    }

    /// The answer to [`LinkStep::Transports`] or [`LinkStep::Token`].
    pub fn answer(&mut self, ask: Ask, result: Result<Reply, Failure>, now: Now) -> Vec<LinkStep> {
        let mut steps = Vec::new();
        if self.closed {
            return steps;
        }
        if self.list == List::Asking(ask) {
            self.listed(result, now.running, &mut steps);
        } else if let Some(index) = self
            .servers
            .iter()
            .position(|server| matches!(&server.phase, Phase::Asking { ask: it, .. } if *it == ask))
        {
            let token = result.and_then(|reply| match reply {
                Reply::Token(token) => self.checked(index, token),
                _ => Err(Failure::Refused("not an answer to this".to_owned())),
            });
            match token {
                Ok((token, address)) => self.connect(index, token, address, now, &mut steps),
                Err(failure) => self.no_token(index, &failure, now.running, &mut steps),
            }
        }
        steps.extend(self.go(now.running));
        steps
    }

    /// Something happened on a connection.
    pub fn event(&mut self, link: LinkId, event: &LinkEvent, now: Now) -> Vec<LinkStep> {
        let mut servers = self.servers.iter_mut();
        // Connections that we closed or replaced may still have something to say.
        let Some(server) = servers.find(|server| server.link() == Some(link)) else {
            return Vec::new();
        };
        match event {
            LinkEvent::Connected {
                identity,
                can_publish,
            } => {
                server.failures = 0;
                server.people.clear();
                server.phase = Phase::Up(Up {
                    link,
                    identity: identity.clone(),
                    can_publish: *can_publish,
                    interrupted: false,
                });
            }
            LinkEvent::Reconnecting | LinkEvent::Reconnected => {
                if let Phase::Up(up) = &mut server.phase {
                    up.interrupted = *event == LinkEvent::Reconnecting;
                }
            }
            LinkEvent::Closed { refused, .. } => {
                if server.is_home && *refused && !self.ever_up {
                    self.ended.get_or_insert(EndReason::Refused);
                }
                server.fail(None, now.running);
            }
            LinkEvent::Joined { identity } => {
                person(&mut server.people, identity);
            }
            LinkEvent::Left { identity } => {
                server.people.remove(identity);
            }
            LinkEvent::Stream {
                identity,
                kind,
                muted,
                encrypted,
            } => {
                if let Some(person) = person(&mut server.people, identity) {
                    let sent = Sent {
                        muted: *muted,
                        encrypted: *encrypted,
                    };
                    person.streams.insert(*kind, sent);
                }
            }
            LinkEvent::StreamGone { identity, kind } => {
                if let Some(person) = server.people.get_mut(identity) {
                    person.streams.remove(kind);
                }
            }
            LinkEvent::Decrypting { identity, problem } => {
                if let Some(person) = person(&mut server.people, identity) {
                    person.problem = *problem;
                }
            }
            LinkEvent::Speaking(_) => {}
        }
        self.go(now.running)
    }

    /// Time has passed, see [`Links::next_change`].
    pub fn time(&mut self, now: Now) -> Vec<LinkStep> {
        self.go(now.running)
    }

    /// The call is over: closes everything, for good.
    pub fn close(&mut self) -> Vec<LinkStep> {
        self.closed = true;
        self.wake = None;
        self.guest_at = None;
        let servers = std::mem::take(&mut self.servers).into_iter();
        servers
            .filter_map(|server| server.link())
            .map(|link| LinkStep::Disconnect { link })
            .collect()
    }

    pub fn next_change(&self) -> Option<Duration> {
        self.wake
    }

    /// Why the call cannot go on, for example because our media server is gone for too long.
    /// Another member's server never ends it.
    pub fn ended(&self) -> Option<EndReason> {
        self.ended
    }

    /// Whether we know which media servers our homeserver has, and with it what
    /// [`Links::transport`] says.
    pub fn knows_home(&self) -> bool {
        self.list == List::Known
    }

    /// Where our membership says that we publish. Others work out from it which participant we
    /// are, so it goes with the way we got our token (PROTOCOL.md 4.4).
    pub fn transport(&self) -> Option<Transport> {
        let Some(home) = &self.home else {
            let server = self.servers.iter().find(|server| {
                let link = server.link();
                link.is_some() && link == self.guest_at
            })?;
            return match server.way.clone()? {
                TokenWay::Homeserver { url, server_name } => Some(Transport {
                    url: Some(url),
                    service_url: None,
                    server_name,
                }),
                TokenWay::OldService { service } | TokenWay::Service { service } => {
                    Some(Transport {
                        url: None,
                        service_url: Some(service),
                        server_name: None,
                    })
                }
            };
        };
        let mut said = home.clone();
        said.server_name = None;
        if self.format == Format::Sticky && said.url.is_some() {
            let way = self.home_server().and_then(|server| server.way.as_ref());
            if matches!(way, Some(TokenWay::OldService { .. })) {
                said.url = None;
            } else {
                said.service_url = None;
            }
        }
        Some(said)
    }

    /// The connection to publish on, while it is up and we may.
    pub fn publish_on(&self) -> Option<LinkId> {
        if self.home.is_none() {
            return self.guest_at;
        }
        let up = self.home_server()?.up()?;
        up.can_publish.then_some(up.link)
    }

    /// Whether we are on a media server and nothing is interrupted: our own, or if there is
    /// none, that of anybody.
    pub fn is_up(&self) -> bool {
        let as_guest = self.list == List::Known && self.home.is_none();
        self.servers.iter().any(|server| {
            (server.is_home || as_guest) && server.up().is_some_and(|up| !up.interrupted)
        })
    }

    /// Who we are on the media servers, which is whom our own key is set for.
    pub fn our_identities(&self) -> BTreeSet<String> {
        let ups = self.servers.iter().filter_map(Server::up);
        ups.map(|up| up.identity.clone()).collect()
    }

    /// The member that a participant is.
    pub fn member<'a>(
        &self,
        link: LinkId,
        identity: &str,
        members: &'a [Member],
    ) -> Option<&'a Member> {
        let (member, _) = self.owner(link, identity, &owners(members), members)?;
        members.get(member)
    }

    /// How each of `members` is there, in their order.
    pub fn participants(&self, members: &[Member]) -> Vec<Presence> {
        let owners = owners(members);
        // Where they said they would be counts more than where else somebody has their name.
        let mut found: Vec<(bool, Presence)> = members.iter().map(|_| Default::default()).collect();
        let mut meet = |link, identity: &str, person: &Person| {
            let Some((member, expected)) = self.owner(link, identity, &owners, members) else {
                return;
            };
            let Some((was_expected, presence)) = found.get_mut(member) else {
                return;
            };
            if expected && !*was_expected {
                *presence = Presence::default();
                *was_expected = true;
            }
            if expected == *was_expected {
                self.add(presence, person);
            }
        };
        for server in &self.servers {
            let Some(up) = server.up() else {
                continue;
            };
            meet(up.link, &up.identity, &Person::default());
            for (identity, person) in &server.people {
                meet(up.link, identity, person);
            }
        }
        found.into_iter().map(|(_, presence)| presence).collect()
    }

    fn add(&self, presence: &mut Presence, person: &Person) {
        presence.connected = true;
        presence.undecryptable = presence.undecryptable.or(person.problem);
        for (kind, sent) in &person.streams {
            if self.encrypted && !sent.encrypted {
                presence.undecryptable = Some(Undecryptable::Cleartext);
            } else if presence.streams.iter().all(|known| known.kind != *kind) {
                presence.streams.push(Stream {
                    kind: *kind,
                    muted: sent.muted,
                });
            }
        }
    }

    /// Which of `members` a participant is, and whether they said they would be there.
    fn owner(
        &self,
        link: LinkId,
        identity: &str,
        owners: &BTreeMap<String, usize>,
        members: &[Member],
    ) -> Option<(usize, bool)> {
        let index = *owners.get(identity)?;
        let there = members.get(index)?.transports.iter().find_map(usable);
        let names = there.map(|there| names_of(&there)).unwrap_or_default();
        let server = self.servers.iter().find(|it| it.link() == Some(link))?;
        let name = names.first();
        Some((index, name.is_some_and(|name| server.names.contains(name))))
    }

    fn home_server(&self) -> Option<&Server> {
        self.servers.iter().find(|server| server.is_home)
    }

    /// The media servers of our homeserver are known, or cannot be asked for.
    fn listed(&mut self, result: Result<Reply, Failure>, now: Duration, steps: &mut Vec<LinkStep>) {
        let home = match result {
            Ok(Reply::Transports(all)) => all.iter().find_map(usable),
            Err(failure @ (Failure::Unreachable(_) | Failure::Limited(_))) => {
                self.list_failures += 1;
                let again_at = now + pause(self.list_failures, Some(&failure));
                self.list = List::Waiting { again_at };
                return;
            }
            _ => None,
        };
        self.list = List::Known;
        let Some(home) = home else {
            return;
        };
        let ways = ways_home(&home, self.format);
        let names: BTreeSet<_> = names_of(&home).into_iter().collect();
        // Members may be there already, and we may have come to them another way.
        let (same, mut others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.servers)
            .into_iter()
            .partition(|server| !server.names.is_disjoint(&names));
        let mut server = Server {
            names,
            is_home: true,
            ways,
            phase: Phase::Waiting { until: now },
            way: None,
            failures: 0,
            unused_since: Some(now),
            people: BTreeMap::new(),
        };
        for old in same {
            // Kept if we are there under the name that others will look for.
            if old.link().is_some() && old.way.as_ref() == server.ways.first() {
                server.phase = old.phase.clone();
                server.way = old.way.clone();
                server.people = old.people.clone();
            }
            absorb(&mut server, old, steps);
        }
        others.insert(0, server);
        self.servers = others;
        self.home = Some(home);
        self.guest_at = None;
    }

    /// The token, and the address of its server as we compare it.
    fn checked(&self, index: usize, token: Token) -> Result<(Token, String), Failure> {
        let refuse = |why: &str| Err(Failure::Refused(why.to_owned()));
        let Some(address) = address(&token.url, SOCKETS) else {
            return refuse("no address of a media server");
        };
        let Some(server) = self.servers.get(index) else {
            return refuse("nobody asked for it");
        };
        // A service named by another member does not decide where a known address leads.
        if !server.is_home && server.has_address() && !server.names.contains(&address) {
            return refuse("another media server than announced");
        }
        Ok((token, address))
    }

    fn connect(
        &mut self,
        index: usize,
        token: Token,
        address: String,
        now: Now,
        steps: &mut Vec<LinkStep>,
    ) {
        let mut server = self.servers.remove(index);
        let same = self
            .servers
            .iter()
            .position(|other| other.names.contains(&address));
        if let Some(same) = same {
            let other = &mut self.servers[same];
            if !server.is_home && (other.is_home || other.link().is_some()) {
                other.names.append(&mut server.names);
                if server.unused_since.is_none() {
                    other.unused_since = None;
                }
                return;
            }
            let other = self.servers.remove(same);
            absorb(&mut server, other, steps);
        }
        server.names.insert(address);
        if server.unused_since.is_some() && !server.is_home {
            server.phase = Phase::Waiting { until: now.running };
        } else {
            self.linked += 1;
            let link = LinkId(self.linked);
            server.phase = Phase::Connecting(link);
            steps.push(LinkStep::Connect { link, token });
        }
        self.servers.push(server);
    }

    /// Goes on to the next way to a token, or gives up for a while.
    fn no_token(
        &mut self,
        index: usize,
        failure: &Failure,
        now: Duration,
        steps: &mut Vec<LinkStep>,
    ) {
        let Some(server) = self.servers.get_mut(index) else {
            return;
        };
        let Phase::Asking { then, .. } = &server.phase else {
            return;
        };
        let mut then = then.clone();
        let tried = server.way.clone();
        if *failure == Failure::Unsupported && server.ways.len() > 1 {
            // It will not learn to during the call.
            server.ways.retain(|way| Some(way) != tried.as_ref());
        }
        // A service of another member gets a token that proves who we are, so it is only asked
        // if our homeserver cannot do it.
        let from_homeserver = |way: &TokenWay| matches!(way, TokenWay::Homeserver { .. });
        if tried.as_ref().is_some_and(from_homeserver) && *failure != Failure::Unsupported {
            then.retain(from_homeserver);
        }
        let may_work_later = matches!(failure, Failure::Unreachable(_) | Failure::Limited(_));
        if self.home.is_none() && may_work_later {
            // With a token of the newer service we could only listen.
            then.retain(|way| !matches!(way, TokenWay::Service { .. }));
        }
        if !then.is_empty() {
            let way = then.remove(0);
            self.ask_for_token(index, way, then, steps);
            return;
        }
        if server.is_home && !self.ever_up {
            let reason = match failure {
                _ if may_work_later => None,
                Failure::Unsupported => Some(EndReason::Unsupported),
                _ => Some(EndReason::Refused),
            };
            self.ended = self.ended.or(reason);
        }
        server.fail(Some(failure), now);
    }

    fn ask_for_token(
        &mut self,
        index: usize,
        way: TokenWay,
        then: Vec<TokenWay>,
        steps: &mut Vec<LinkStep>,
    ) {
        let ask = self.next_ask();
        if let Some(server) = self.servers.get_mut(index) {
            server.phase = Phase::Asking { ask, then };
            server.way = Some(way.clone());
            steps.push(LinkStep::Token { ask, way });
        }
    }

    /// Does what is due, and notes when to look again.
    fn go(&mut self, now: Duration) -> Vec<LinkStep> {
        let mut steps = Vec::new();
        self.wake = None;
        if self.closed {
            return steps;
        }
        if let List::Waiting { again_at } = self.list
            && self.is_due(again_at, now)
        {
            let ask = self.next_ask();
            self.list = List::Asking(ask);
            steps.push(LinkStep::Transports { ask });
        }
        self.drop_unused(now, &mut steps);
        for index in 0..self.servers.len() {
            let server = &self.servers[index];
            let Phase::Waiting { until } = server.phase else {
                continue;
            };
            if (server.is_home || server.unused_since.is_none()) && self.is_due(until, now) {
                let mut ways = self.servers[index].ways.clone();
                if !ways.is_empty() {
                    let first = ways.remove(0);
                    self.ask_for_token(index, first, ways, &mut steps);
                }
            }
        }
        self.choose_where_to_publish();
        self.watch_our_side(now);
        steps
    }

    fn drop_unused(&mut self, now: Duration, steps: &mut Vec<LinkStep>) {
        for server in std::mem::take(&mut self.servers) {
            // Others look for us where we publish as a guest.
            let is_ours =
                server.is_home || (server.up().is_some() && server.link() == self.guest_at);
            let ends = server.unused_since.filter(|_| !is_ours);
            if ends.is_some_and(|since| self.is_due(since + LINGER, now)) {
                steps.extend(server.link().map(|link| LinkStep::Disconnect { link }));
            } else {
                self.servers.push(server);
            }
        }
    }

    /// Without a media server of our own we publish on that of another member, if it lets us.
    fn choose_where_to_publish(&mut self) {
        if self.home.is_some() || self.list != List::Known {
            return;
        }
        let may = |server: &&Server| {
            server.can_be_found() && server.up().is_some_and(|up| up.can_publish)
        };
        let mut fit = self.servers.iter().filter(may).filter_map(Server::link);
        let still = fit.clone().find(|link| Some(*link) == self.guest_at);
        self.guest_at = still.or_else(|| fit.next());
    }

    /// Ends the call if we do not get onto a media server in time.
    fn watch_our_side(&mut self, now: Duration) {
        if self.ended.is_some() {
            return;
        }
        let nowhere = self.list == List::Known && self.home.is_none() && self.servers.is_empty();
        if self.is_up() {
            self.ever_up = true;
            self.down_since = None;
        } else if self.ever_up {
            let since = *self.down_since.get_or_insert(now);
            if self.is_due(since + BACK_WITHIN, now) {
                self.ended = Some(if nowhere {
                    EndReason::NoMediaServer
                } else {
                    EndReason::ConnectionLost
                });
            }
        } else if nowhere && self.members_known {
            self.ended = Some(EndReason::NoMediaServer);
        } else if self.is_due(self.began + UP_WITHIN, now) {
            self.ended = Some(EndReason::Unreachable);
        }
    }

    fn next_ask(&mut self) -> Ask {
        self.asked += 1;
        Ask(self.asked)
    }

    fn is_due(&mut self, at: Duration, now: Duration) -> bool {
        let due = at <= now;
        if !due {
            self.wake = Some(self.wake.map_or(at, |wake| wake.min(at)));
        }
        due
    }
}

/// `old` turned out to be the same server.
fn absorb(server: &mut Server, old: Server, steps: &mut Vec<LinkStep>) {
    if old.link() != server.link() {
        steps.extend(old.link().map(|link| LinkStep::Disconnect { link }));
    }
    server.names.extend(old.names);
    if old.unused_since.is_none() {
        server.unused_since = None;
    }
    if !server.is_home {
        for way in old.ways {
            if !server.ways.contains(&way) && server.ways.len() < MOST_WAYS {
                server.ways.push(way);
            }
        }
    }
}

/// A media server that has room for any number of participants could make us remember them.
fn person<'a>(people: &'a mut BTreeMap<String, Person>, identity: &str) -> Option<&'a mut Person> {
    if people.len() >= MOST_PEOPLE && !people.contains_key(identity) {
        return None;
    }
    Some(people.entry(identity.to_owned()).or_default())
}

/// Which member each identity belongs to; the newer one, should two have the same.
fn owners(members: &[Member]) -> BTreeMap<String, usize> {
    let mut sorted: Vec<_> = members.iter().enumerate().collect();
    sorted.sort_by_key(|(_, member)| (member.joined_at_ms, &member.id));
    let mut owners = BTreeMap::new();
    for (index, member) in sorted {
        for identity in identity::candidates(member) {
            owners.insert(identity, index);
        }
    }
    owners
}

/// How to get a token for our own server, and how others will know us there (PROTOCOL.md 4.4).
fn ways_home(home: &Transport, format: Format) -> Vec<TokenWay> {
    let homeserver = home.url.clone().map(|url| TokenWay::Homeserver {
        url,
        server_name: None,
    });
    let service = home.service_url.clone();
    let service = service.map(|service| TokenWay::OldService { service });
    let (first, second) = match format {
        // Clients from before 2026 know us by the name that the old service gives us.
        Format::State => (service, homeserver),
        Format::Sticky => (homeserver, service),
    };
    first.into_iter().chain(second).collect()
}

/// How to get a token for the server of these members.
fn ways_to(there: &[&(Transport, &Member)], us: &DeviceAddress, has_home: bool) -> Vec<TokenWay> {
    let mut by_homeserver = Vec::new();
    let mut by_service = Vec::new();
    let mut by_old_service = Vec::new();
    for (transport, member) in there {
        let theirs = transport.server_name.as_deref();
        let theirs = theirs.or_else(|| server_of(&member.user_id));
        let server_name = theirs.filter(|name| Some(*name) != server_of(&us.user_id));
        by_homeserver.extend(transport.url.clone().map(|url| TokenWay::Homeserver {
            url,
            server_name: server_name.map(str::to_owned),
        }));
        if let Some(service) = &transport.service_url {
            by_service.push(TokenWay::Service {
                service: service.clone(),
            });
            by_old_service.push(TokenWay::OldService {
                service: service.clone(),
            });
        }
    }
    // As a guest we publish there, which only the old one gives us a name for.
    let (then, last) = if has_home {
        (by_service, by_old_service)
    } else {
        (by_old_service, by_service)
    };
    let mut ways: Vec<TokenWay> = Vec::new();
    for way in by_homeserver.into_iter().chain(then).chain(last) {
        if ways.len() < MOST_WAYS && !ways.contains(&way) {
            ways.push(way);
        }
    }
    ways
}

fn server_of(user_id: &str) -> Option<&str> {
    user_id.split_once(':').map(|(_, server)| server)
}

/// What there is of a transport that we would connect to.
fn usable(transport: &Transport) -> Option<Transport> {
    let keep = |url: &Option<String>, schemes| {
        let url = url.as_ref()?;
        address(url, schemes).map(|_| url.clone())
    };
    let sane = Transport {
        url: keep(&transport.url, SOCKETS),
        service_url: keep(&transport.service_url, SERVICES),
        server_name: transport.server_name.clone(),
    };
    (sane.url.is_some() || sane.service_url.is_some()).then_some(sane)
}

/// The names of a media server, the better one first.
fn names_of(transport: &Transport) -> Vec<String> {
    let url = transport.url.as_deref();
    let service = transport.service_url.as_deref();
    let url = url.and_then(|url| address(url, SOCKETS));
    let service = service.and_then(|service| address(service, SERVICES));
    url.into_iter().chain(service).collect()
}

/// A scheme and its port, the encrypted one first. The other one is for a server on this computer.
type Schemes = [(&'static str, &'static str); 2];
const SOCKETS: Schemes = [("wss", ":443"), ("ws", ":80")];
const SERVICES: Schemes = [("https", ":443"), ("http", ":80")];

/// `url` in the one spelling that we compare, if it is one we would connect to.
fn address(url: &str, schemes: Schemes) -> Option<String> {
    // Programs disagree on what such characters mean, and none of them belongs there.
    let odd = |it: char| it.is_whitespace() || it.is_control() || it == '\\';
    if url.len() > LONGEST_ADDRESS || url.contains(odd) {
        return None;
    }
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let place = schemes.iter().position(|(known, _)| *known == scheme)?;
    let (_, port) = schemes[place];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let host = host.to_ascii_lowercase();
    let host = host.strip_suffix(port).unwrap_or(&host);
    let fits = |it: char| it.is_ascii_alphanumeric() || ".-_:[]".contains(it);
    if host.is_empty() || host.starts_with(':') || !host.chars().all(fits) {
        return None;
    }
    let name = match host.strip_prefix('[') {
        Some(six) => six.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    if place > 0 && !["localhost", "127.0.0.1", "::1"].contains(&name) {
        return None;
    }
    let path = path.split('#').next().unwrap_or_default();
    Some(format!("{scheme}://{host}{}", path.trim_end_matches('/')))
}

#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;
