//! One call that we are in, from the wish to join until the last trace of us is gone.
//!
//! The rules live in the modules next to this one; a session passes on what each has to know and
//! gives out what they want done. Joining runs in three lines that do not wait for each other
//! (PROTOCOL.md 9.2, #1000): our membership, the connection to our media server, and our key on
//! its way to the others. They meet where sound and pictures start: [`Output::PublishOn`] comes
//! once the connection is up and the others had time to get the key.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::hands::{self, Hands};
use crate::hold::{Hold, MemberName, name_of};
use crate::keys::{KeyStep, MakeKey, OurKeys, SendId, TheirKeys, Us};
use crate::lifeline::{self, LEAVE_WITHIN, Lifeline, LifelineStep};
use crate::links::{self, LinkStep, Links, UP_WITHIN};
use crate::members::{self, Format, Member, Own, Slot};
use crate::port::{
    CallRoom, Denied, DeviceAddress, Failure, Input, LinkEvent, LinkId, Now, Outgoing, Output,
    Reply, Request, RequestId, TokenRequest, Wish, WishId,
};
use crate::ring::{Ring, RingSend, RingState};
use crate::view::{CallEvent, CallKind, CallStatus, EndReason, Intent, Participant};

/// A leave has to stick for as long as the membership that it takes back can.
const LEAVE_STICKS: Duration = Duration::from_secs(60 * 60);
/// Hands that were up before we came are asked for, for this many members.
const MOST_HANDS_ASKED: usize = 50;
/// How long a reaction shows. We send no other before that.
pub const REACTION_SHOWS: Duration = Duration::from_secs(5);
/// One thing leads to another, but never this often.
const MOST_ROUNDS: usize = 16;

/// How to join.
#[derive(Clone, Debug)]
pub struct Config {
    pub format: Format,
    pub kind: CallKind,
    /// We start the call, so the others are to be told. Nothing is said if somebody is there.
    pub announce: bool,
    pub intent: Intent,
    pub room_id: String,
    pub us: DeviceAddress,
    /// Whom a one-to-one call is with, where that is known.
    pub other: Option<String>,
    /// For our member id.
    pub random: [u8; 16],
    pub make_key: MakeKey,
}

/// Who a request was made for.
#[derive(Clone, Debug)]
enum For {
    Slot,
    Lifeline(lifeline::Ask),
    Key(SendId),
    Links(links::Ask),
    Notification,
    Withdrawal,
    OurHand,
    Hands,
    Reaction(WishId),
    Nobody,
}

/// Opening the call before the first one joins it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Opening {
    Due { at: Duration },
    Asked,
    Done,
}

#[derive(Clone, Debug)]
pub struct Session {
    kind: CallKind,
    room_id: String,
    us: DeviceAddress,
    own: Own,
    room: CallRoom,
    began: Duration,

    opening: Opening,
    opening_failures: u32,
    /// The room has shown the slot open.
    was_open: bool,

    lifeline: Lifeline,
    our_keys: OurKeys,
    their_keys: TheirKeys,
    links: Links,
    ring: Ring,
    hands: Hands,
    hold: Hold,
    /// When the members have to be looked at again though the room did not change.
    look_again: Option<Duration>,

    members: Vec<Member>,
    identities: BTreeMap<String, Vec<String>>,
    sending: BTreeSet<MemberName>,
    /// Users who can read an encrypted leave that was scheduled so far.
    readers: BTreeSet<String>,
    /// A membership that waits until the slot is open and our media server known.
    waiting_join: Option<(lifeline::Ask, LifelineStep)>,
    /// What our membership in the room says about where we publish.
    said: Option<crate::port::Transport>,
    speaking: BTreeMap<LinkId, Vec<(String, f32)>>,
    publishing_on: Option<LinkId>,
    was_up: bool,
    reacted_at: Option<Duration>,

    asked: u64,
    waiting: BTreeMap<RequestId, For>,
    ended: Option<EndReason>,
    leave_by: Option<Duration>,
}

impl Session {
    /// Joins the call of `room`.
    pub fn new(config: Config, room: CallRoom, now: Now) -> (Self, Vec<Output>) {
        let Config {
            format,
            kind,
            announce,
            intent,
            room_id,
            us,
            other,
            random,
            make_key,
        } = config;
        let (slot_id, opening) = match format {
            Format::Sticky => {
                let (id, slot) = members::slot(&room);
                let opening = match slot {
                    Slot::Open => Opening::Done,
                    Slot::Missing | Slot::Closed => Opening::Due { at: now.running },
                };
                (id, opening)
            }
            // Calls in the old format have no slot.
            Format::State => (crate::names::ROOM_SLOT.to_owned(), Opening::Done),
        };
        let member_id = members::own_member_id(format, &us.user_id, &us.device_id, random);
        let in_keys = Us {
            room_id: room_id.clone(),
            member_id: member_id.clone(),
            device: us.clone(),
        };
        let (links, first) = Links::new(format, room.encrypted, us.clone(), now);
        let own = Own {
            user_id: us.user_id.clone(),
            device_id: us.device_id.clone(),
            member_id: member_id.clone(),
            format,
            slot_id: slot_id.clone(),
            transport: crate::port::Transport {
                url: None,
                service_url: None,
                server_name: None,
            },
            intent: Some(intent),
        };
        let mut session = Self {
            kind,
            room_id,
            own,
            began: now.running,
            opening,
            opening_failures: 0,
            was_open: opening == Opening::Done && format == Format::Sticky,
            lifeline: Lifeline::new(format, now),
            our_keys: OurKeys::new(room.encrypted, in_keys.clone(), make_key, now),
            their_keys: TheirKeys::new(room.encrypted, in_keys),
            links,
            ring: Ring::new(
                kind,
                announce,
                Some(intent),
                slot_id,
                us.user_id.clone(),
                other,
            ),
            hands: Hands::new(member_id, us.user_id.clone()),
            hold: Hold::default(),
            look_again: None,
            members: Vec::new(),
            identities: BTreeMap::new(),
            sending: BTreeSet::new(),
            readers: BTreeSet::new(),
            waiting_join: None,
            said: None,
            speaking: BTreeMap::new(),
            publishing_on: None,
            was_up: false,
            reacted_at: None,
            asked: 0,
            waiting: BTreeMap::new(),
            ended: None,
            leave_by: None,
            us,
            room,
        };
        let mut out = Vec::new();
        session.link_steps(first, &mut out);
        session.look(now, &mut out);
        let there = session.others().take(MOST_HANDS_ASKED);
        let events: Vec<_> = there.map(|member| member.event_id.clone()).collect();
        for event_id in events {
            session.ask(For::Hands, Request::Hands { event_id }, &mut out);
        }
        session.settle(now, &mut out);
        (session, out)
    }

    /// Takes in what happened and says what to do about it.
    pub fn handle(&mut self, now: Now, input: Input) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::Room(room) => {
                self.room = room;
                self.look(now, &mut out);
            }
            Input::Message(event) => {
                self.ring.declined(&event);
                if let Some((member_id, emoji)) = self.hands.event(&event, now.wall_ms) {
                    out.push(Output::Tell(CallEvent::Reaction { member_id, emoji }));
                }
            }
            Input::Redacted { event_id } => self.hands.redacted(&event_id),
            Input::Key(message) => out.extend(self.their_keys.receive(&message, now)),
            Input::Answer(id, result) => self.answer(id, result, now, &mut out),
            Input::Link(link, event) => self.link_event(link, &event, now, &mut out),
            Input::Wish(id, wish) => self.wish(id, wish, now, &mut out),
            Input::Leave => self.end(EndReason::Left, now, &mut out),
            Input::Time => {}
        }
        self.settle(now, &mut out);
        out
    }

    /// When to call again with [`Input::Time`], if nothing happens before.
    pub fn wake_at(&self) -> Option<Duration> {
        if self.is_over() {
            return None;
        }
        let opening = match self.opening {
            Opening::Due { at } if self.ended.is_none() => Some(at),
            Opening::Due { .. } | Opening::Asked | Opening::Done => None,
        };
        let opened_by = (self.ended.is_none() && self.opening != Opening::Done)
            .then_some(self.began + UP_WITHIN);
        [
            opening,
            opened_by,
            self.look_again.filter(|_| self.ended.is_none()),
            self.lifeline.next_change(),
            self.our_keys.next_change().filter(|_| self.ended.is_none()),
            self.their_keys
                .next_change()
                .filter(|_| self.ended.is_none()),
            self.links.next_change(),
            self.ring.next_change(),
            self.leave_by,
        ]
        .into_iter()
        .flatten()
        .min()
    }

    pub fn status(&self) -> CallStatus {
        if let Some(reason) = self.ended {
            CallStatus::Ended(reason)
        } else if self.ring.state() == RingState::Ringing {
            CallStatus::Ringing
        } else if self.links.is_up() {
            CallStatus::Connected
        } else if self.was_up {
            CallStatus::Reconnecting
        } else {
            CallStatus::Connecting
        }
    }

    /// Whether we are out of the call and nothing is left to do.
    pub fn is_over(&self) -> bool {
        self.ended.is_some()
            && self.lifeline.is_over()
            && !self.ring.in_flight()
            && !self
                .waiting
                .values()
                .any(|whose| matches!(whose, For::Withdrawal))
    }

    pub fn member_id(&self) -> &str {
        &self.own.member_id
    }

    pub fn is_encrypted(&self) -> bool {
        self.room.encrypted
    }

    /// Everybody in the call, we among them from the start. Streams of ours are not listed: who
    /// publishes them knows better.
    pub fn participants(&self) -> Vec<Participant> {
        let presences = self.links.participants(&self.members);
        let mut all: Vec<Participant> = self
            .members
            .iter()
            .zip(presences)
            .filter(|(member, _)| !self.is_ours(member))
            .map(|(member, there)| Participant {
                member_id: member.id.clone(),
                user_id: member.user_id.clone(),
                device_id: member.device_id.clone(),
                is_local: false,
                connected: there.connected,
                undecryptable: there.undecryptable,
                streams: there.streams,
                hand_raised_at_ms: self.hands.raised_at(&member.user_id, &member.id),
            })
            .collect();
        all.insert(
            0,
            Participant {
                member_id: self.own.member_id.clone(),
                user_id: self.us.user_id.clone(),
                device_id: Some(self.us.device_id.clone()),
                is_local: true,
                connected: self.links.is_up(),
                undecryptable: None,
                streams: Vec::new(),
                hand_raised_at_ms: self.hands.raised_at(&self.us.user_id, &self.own.member_id),
            },
        );
        all
    }

    /// The member that a participant of a media server is.
    pub fn member_of(&self, link: LinkId, identity: &str) -> Option<&str> {
        let member = self.links.member(link, identity, &self.members)?;
        Some(&member.id)
    }

    /// The names a member may have on media servers.
    pub fn identities_of(&self, member_id: &str) -> &[String] {
        self.identities.get(member_id).map_or(&[], Vec::as_slice)
    }

    /// Our membership, or one that a crash of this device left behind.
    fn is_ours(&self, member: &Member) -> bool {
        member.user_id == self.us.user_id
            && (member.id == self.own.member_id
                || member.device_id.as_deref() == Some(&self.us.device_id))
    }

    fn others(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|member| !self.is_ours(member))
    }

    fn ask(&mut self, whose: For, request: Request, out: &mut Vec<Output>) {
        self.asked += 1;
        let id = RequestId(self.asked);
        self.waiting.insert(id, whose);
        out.push(Output::Ask(id, request));
    }

    /// Works out who is in the call, and tells everybody who has to know.
    fn look(&mut self, now: Now, out: &mut Vec<Output>) {
        if self.ended.is_some() {
            // Only whether our own membership is still there matters by now.
            let present = members::present(&self.room, now.wall_ms).members;
            self.own_membership(&present, now, out);
            return;
        }
        let (members, again) = self.hold.view(&self.room, &self.sending, now);
        self.look_again = again;
        if self.own.format == Format::Sticky {
            match members::slot(&self.room).1 {
                Slot::Open => self.was_open = true,
                Slot::Closed if self.was_open => {
                    self.end(EndReason::SlotClosed, now, out);
                    return;
                }
                Slot::Closed | Slot::Missing => {}
            }
        }
        self.own_membership(&members, now, out);
        self.hands.members(&members);
        if members != self.members {
            self.identities = crate::identity::by_member(&members);
            self.members = members;
            let new = self.our_keys.members(&self.members, now);
            self.key_steps(new, out);
            out.extend(self.their_keys.members(&self.members, now));
            let new = self.links.members(&self.members, now);
            self.link_steps(new, out);
        } else if !self.was_told() {
            // Nobody there is news as well, the first time.
            let new = self.our_keys.members(&self.members, now);
            self.key_steps(new, out);
            let new = self.links.members(&self.members, now);
            self.link_steps(new, out);
        }
        self.ring.members(&self.members);
        self.let_newcomers_read(now, out);
    }

    /// Whether the members were given out before.
    fn was_told(&self) -> bool {
        !self.readers.is_empty()
    }

    fn own_membership(&mut self, members: &[Member], now: Now, out: &mut Vec<Output>) {
        let ours = members
            .iter()
            .find(|member| member.user_id == self.us.user_id && member.id == self.own.member_id);
        let steps = self.lifeline.room(ours, now);
        self.lifeline_steps(steps, out);
    }

    /// A scheduled leave is encrypted for those who are in the room by then. Who joins the room
    /// later shows when they come into the call.
    fn let_newcomers_read(&mut self, now: Now, out: &mut Vec<Output>) {
        let first = self.readers.is_empty();
        let mut new = self.readers.insert(self.us.user_id.clone());
        for member in &self.members {
            new |= self.readers.insert(member.user_id.clone());
        }
        if new && !first && self.room.encrypted && self.own.format == Format::Sticky {
            let steps = self.lifeline.renew(now);
            self.lifeline_steps(steps, out);
        }
    }

    fn answer(
        &mut self,
        id: RequestId,
        result: Result<Reply, Failure>,
        now: Now,
        out: &mut Vec<Output>,
    ) {
        let Some(whose) = self.waiting.remove(&id) else {
            return;
        };
        let event_id = match &result {
            Ok(Reply::Sent { event_id }) => Some(event_id.clone()),
            _ => None,
        };
        match whose {
            For::Slot => self.opened(result, now, out),
            For::Lifeline(ask) => {
                let steps = self.lifeline.answer(ask, result, now);
                self.lifeline_steps(steps, out);
            }
            For::Key(send) => {
                let steps = self.our_keys.answer(send, result, now);
                self.key_steps(steps, out);
            }
            For::Links(ask) => {
                let steps = self.links.answer(ask, result, now);
                self.link_steps(steps, out);
            }
            For::Notification => match event_id {
                Some(event_id) => self.ring.sent(&event_id),
                None => self.ring.not_sent(),
            },
            For::OurHand => match event_id {
                Some(event_id) => self.hands.sent(&event_id, now.wall_ms),
                None => self.hands.not_sent(),
            },
            For::Hands => {
                let Ok(Reply::Events(events)) = result else {
                    return;
                };
                for event in events {
                    // History of a hand, never a reaction to show.
                    let _ = self.hands.event(&event, now.wall_ms);
                }
            }
            For::Reaction(wish) => out.push(match result {
                Ok(_) => Output::Granted(wish),
                Err(why) => {
                    self.reacted_at = None;
                    Output::Denied(wish, Denied::Failed(why))
                }
            }),
            For::Withdrawal | For::Nobody => {}
        }
    }

    fn opened(&mut self, result: Result<Reply, Failure>, now: Now, out: &mut Vec<Output>) {
        if self.ended.is_some() {
            return;
        }
        match result {
            Ok(_) => self.opening = Opening::Done,
            Err(failure @ (Failure::Unreachable(_) | Failure::Limited(_))) => {
                self.opening_failures += 1;
                let wait = lifeline::pause(self.opening_failures, Some(&failure));
                self.opening = Opening::Due {
                    at: now.running + wait,
                };
            }
            // Somebody else may have opened it, or is in a call that has no slot.
            Err(_) if self.was_open || self.others().next().is_some() => {
                self.opening = Opening::Done;
            }
            Err(_) => self.end(EndReason::MayNotStart, now, out),
        }
    }

    fn link_event(&mut self, link: LinkId, event: &LinkEvent, now: Now, out: &mut Vec<Output>) {
        let steps = self.links.event(link, event, now);
        self.link_steps(steps, out);
        match event {
            LinkEvent::Speaking(who) => {
                let named = who.iter().filter_map(|(identity, level)| {
                    let member = self.member_of(link, identity)?;
                    Some((member.to_owned(), *level))
                });
                let named = named.collect();
                self.speaking.insert(link, named);
                self.tell_speaking(out);
            }
            LinkEvent::Closed { .. } => {
                if self.speaking.remove(&link).is_some() {
                    self.tell_speaking(out);
                }
            }
            LinkEvent::Decrypting { identity, problem } => {
                if let Some(member_id) = self.member_of(link, identity).map(str::to_owned) {
                    out.push(Output::Tell(CallEvent::Decrypting {
                        member_id,
                        problem: *problem,
                    }));
                }
            }
            _ => {}
        }
    }

    /// Somebody is on several servers if we both are, so the loudest counts.
    fn tell_speaking(&self, out: &mut Vec<Output>) {
        let mut all: BTreeMap<&str, f32> = BTreeMap::new();
        for (member, level) in self.speaking.values().flatten() {
            let known = all.entry(member).or_insert(*level);
            *known = known.max(*level);
        }
        let all = all.into_iter();
        let all = all.map(|(member, level)| (member.to_owned(), level));
        out.push(Output::Tell(CallEvent::Speaking(all.collect())));
    }

    fn wish(&mut self, id: WishId, wish: Wish, now: Now, out: &mut Vec<Output>) {
        if let Wish::Camera(on) = wish {
            let intent = if on { Intent::Video } else { Intent::Audio };
            if self.own.intent != Some(intent) && self.ended.is_none() {
                self.own.intent = Some(intent);
                let steps = self.lifeline.changed(now);
                self.lifeline_steps(steps, out);
            }
            out.push(Output::Granted(id));
            return;
        }
        let ours = self.lifeline.event_id().map(str::to_owned);
        let Some(ours) = ours.filter(|_| self.ended.is_none()) else {
            out.push(Output::Denied(id, Denied::NotInCall));
            return;
        };
        match wish {
            Wish::RaiseHand(raised) => {
                self.hands.wish(raised);
                out.push(Output::Granted(id));
            }
            Wish::React { emoji, name } => {
                let last = self.reacted_at;
                if last.is_some_and(|at| now.running < at + REACTION_SHOWS) {
                    out.push(Output::Denied(id, Denied::TooSoon));
                    return;
                }
                self.reacted_at = Some(now.running);
                let event = hands::reaction_event(&ours, &emoji, &name);
                self.ask(For::Reaction(id), Request::Send(event), out);
            }
            Wish::Camera(_) => {}
        }
    }

    /// The call is over for us: nothing is sent or received any more, and we leave the room's
    /// call, at whatever point joining is.
    fn end(&mut self, reason: EndReason, now: Now, out: &mut Vec<Output>) {
        if self.ended.is_some() {
            return;
        }
        self.ended = Some(reason);
        self.leave_by = Some(now.running + LEAVE_WITHIN);
        self.publishing_on = None;
        let steps = self.links.close();
        self.link_steps(steps, out);
        self.ring.leave();
        let steps = self.lifeline.leave(now);
        self.lifeline_steps(steps, out);
        if let Some((ask, _)) = self.waiting_join.take() {
            // It was never sent, so there is nothing to take back.
            let never = Err(Failure::Refused("the call is over".to_owned()));
            let steps = self.lifeline.answer(ask, never, now);
            self.lifeline_steps(steps, out);
        }
    }

    /// Goes through everything that may be due, until nothing new comes of it.
    fn settle(&mut self, now: Now, out: &mut Vec<Output>) {
        for _ in 0..MOST_ROUNDS {
            let before = out.len();
            self.round(now, out);
            if out.len() == before {
                break;
            }
        }
    }

    fn round(&mut self, now: Now, out: &mut Vec<Output>) {
        let steps = self.lifeline.time(now);
        self.lifeline_steps(steps, out);
        self.ring.time(now);
        self.ring_steps(out);
        if self.leave_by.is_some_and(|at| at <= now.running) {
            // The server never answered. Nothing waits for it any longer.
            self.ring.not_sent();
            self.waiting.clear();
        }
        if self.ended.is_some() {
            return;
        }

        self.their_keys.time(now);
        let steps = self.our_keys.time(now);
        self.key_steps(steps, out);
        let steps = self.links.time(now);
        self.link_steps(steps, out);
        let steps = self.our_keys.identities(self.links.our_identities());
        self.key_steps(steps, out);

        self.was_up |= self.links.is_up();
        if self.links.is_up() {
            let sending: BTreeSet<_> = self
                .members
                .iter()
                .zip(self.links.participants(&self.members))
                .filter(|(member, there)| !self.is_ours(member) && !there.streams.is_empty())
                .map(|(member, _)| name_of(member))
                .collect();
            // Who starts to send changes nothing until a membership lapses.
            let fewer = !self.sending.is_subset(&sending);
            self.sending = sending;
            if fewer {
                self.look(now, out);
            }
        }
        if self.look_again.is_some_and(|at| at <= now.running) {
            self.look(now, out);
        }
        self.open(now, out);
        if self.ended.is_some() {
            return;
        }
        self.send_membership(now, out);
        if let Some(event_id) = self.lifeline.event_id().map(str::to_owned) {
            self.ring.joined(&event_id, now);
            self.ring_steps(out);
        }
        while let Some(request) = self.hands.next_request() {
            let whose = match &request {
                Request::Send(_) => For::OurHand,
                _ => For::Nobody,
            };
            self.ask(whose, request, out);
        }

        let publish_on = self.links.publish_on();
        if publish_on.is_none() {
            // Published again when we are back.
            self.publishing_on = None;
        } else if self.our_keys.is_ready() && self.publishing_on != publish_on {
            self.publishing_on = publish_on;
            out.extend(publish_on.map(|link| Output::PublishOn { link }));
        }

        let over = match self.ring.state() {
            RingState::Over(reason) if self.kind == CallKind::Direct => Some(reason),
            _ => None,
        };
        let refused = self.lifeline.is_refused().then_some(EndReason::NotAllowed);
        if let Some(reason) = over.or(refused).or(self.links.ended()) {
            self.end(reason, now, out);
        }
    }

    /// Opens the slot if the room has none, or our membership would not count for everybody.
    fn open(&mut self, now: Now, out: &mut Vec<Output>) {
        if self.ended.is_some() {
            return;
        }
        if self.opening != Opening::Done && members::slot(&self.room).1 == Slot::Open {
            self.opening = Opening::Done;
        }
        if self.opening != Opening::Done && now.running >= self.began + UP_WITHIN {
            self.end(EndReason::Unreachable, now, out);
        } else if matches!(self.opening, Opening::Due { at } if at <= now.running) {
            self.opening = Opening::Asked;
            let event = members::slot_event(&self.own.slot_id, self.room.encrypted);
            self.ask(For::Slot, Request::Send(event), out);
        }
    }

    /// Sends the membership that waited, and sends it anew if we publish somewhere else.
    fn send_membership(&mut self, now: Now, out: &mut Vec<Output>) {
        let there = self.links.transport().filter(|_| self.links.knows_home());
        let Some(there) = there.filter(|_| self.opening == Opening::Done) else {
            return;
        };
        self.own.transport = there.clone();
        if let Some((ask, step)) = self.waiting_join.take() {
            self.said = Some(there);
            self.lifeline_step(ask, step, out);
        } else if self.said.as_ref().is_some_and(|said| *said != there) {
            self.said = Some(there);
            let steps = self.lifeline.changed(now);
            self.lifeline_steps(steps, out);
        }
    }

    fn lifeline_steps(&mut self, steps: Vec<(lifeline::Ask, LifelineStep)>, out: &mut Vec<Output>) {
        for (ask, step) in steps {
            if matches!(step, LifelineStep::Join { .. })
                && (self.said.is_none() || self.opening != Opening::Done)
            {
                self.waiting_join = Some((ask, step));
            } else {
                self.lifeline_step(ask, step, out);
            }
        }
    }

    fn lifeline_step(&mut self, ask: lifeline::Ask, step: LifelineStep, out: &mut Vec<Output>) {
        let request = match step {
            LifelineStep::Schedule { after } => Request::Schedule {
                event: self.leave_event(),
                after,
            },
            LifelineStep::Join {
                created_at_ms,
                lasts,
            } => {
                let mut event = members::join_event(&self.own, created_at_ms, lasts);
                members::name_room(&mut event, &self.room_id);
                Request::Send(event)
            }
            LifelineStep::Restart { delay_id } => Request::Restart { delay_id },
            LifelineStep::SendNow { delay_id } => Request::SendNow { delay_id },
            LifelineStep::Cancel { delay_id } => Request::Cancel { delay_id },
            LifelineStep::Leave => Request::Send(self.leave_event()),
        };
        self.ask(For::Lifeline(ask), request, out);
    }

    fn leave_event(&self) -> Outgoing {
        members::leave_event(&self.own, LEAVE_STICKS)
    }

    fn key_steps(&mut self, steps: Vec<KeyStep>, out: &mut Vec<Output>) {
        for step in steps {
            match step {
                KeyStep::Set {
                    identity,
                    index,
                    key,
                } => out.push(Output::SetKey {
                    identity,
                    index,
                    key,
                }),
                KeyStep::Use { identity, index } => out.push(Output::UseKey { identity, index }),
                KeyStep::Send {
                    id,
                    event_type,
                    content,
                    to,
                } => {
                    let request = Request::SendKey {
                        event_type,
                        content,
                        to,
                    };
                    self.ask(For::Key(id), request, out);
                }
            }
        }
    }

    fn link_steps(&mut self, steps: Vec<LinkStep>, out: &mut Vec<Output>) {
        for step in steps {
            match step {
                LinkStep::Transports { ask } => {
                    self.ask(For::Links(ask), Request::Transports, out);
                }
                LinkStep::Token { ask, way } => {
                    let request = TokenRequest {
                        way,
                        slot_id: self.own.slot_id.clone(),
                        member_id: self.own.member_id.clone(),
                    };
                    self.ask(For::Links(ask), Request::Token(request), out);
                }
                LinkStep::Connect { link, token } => out.push(Output::Connect {
                    link,
                    token,
                    encrypted: self.room.encrypted,
                }),
                LinkStep::Disconnect { link } => {
                    if self.speaking.remove(&link).is_some() {
                        self.tell_speaking(out);
                    }
                    out.push(Output::Disconnect { link });
                }
            }
        }
    }

    fn ring_steps(&mut self, out: &mut Vec<Output>) {
        while let Some(send) = self.ring.take_send() {
            let (whose, event) = match send {
                RingSend::Notification(event) => (For::Notification, event),
                RingSend::Withdrawal(event) => (For::Withdrawal, event),
            };
            self.ask(whose, Request::Send(event), out);
        }
    }
}

#[cfg(test)]
mod spec;
#[cfg(test)]
mod tests;
