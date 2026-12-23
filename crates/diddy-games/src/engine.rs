//! One engine per call. The largest table ID ever seen wins, including
//! after it closes. Each state is a complete snapshot, so intermediate states
//! can be dropped. A missing hand is requested by revision, never by address.

use std::collections::{BTreeMap, VecDeque};

use serde::Serialize;
use serde_json::Value;

use crate::protocol::{
    CallDevice, MAX_NUMBER, Message, Phase, Play, State, TableId, hidden, valid_input,
};
use crate::table::{Table, can_start, may_join};
use crate::{Ctx, GameKind, PlayerId, Refusal};

pub use crate::table::Factory;

const RESTATE_MS: u64 = 15_000;
/// A host restates its table that often even if nothing happens. Whoever hears nothing for more
/// than three times takes it for gone: its plugin was switched off or crashed, which nobody says.
const SILENT_MS: u64 = 50_000;
const REQUEST_MS: u64 = 4_000;
/// How far two clocks may be apart. Beyond it a table is not seen at all, and as long as this
/// a forged table can stand in the way of new ones after its sender left.
const CLOCK_MS: u64 = 600_000;
const PUBLIC_MS: u64 = 900;
/// How long a hand the host refused to send waits, unless the reachable devices change.
const RETRY_MS: u64 = 1_000;

/// Separate lanes reserve room for the last snapshot even during a deal or
/// a flood of bad actions. The overall limit follows the plugin across calls.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Public,
    Private,
    Reply,
    Client,
}

#[derive(Default)]
pub(crate) struct Budget(VecDeque<(u64, Lane)>);

impl Budget {
    fn take(&mut self, now: u64, lane: Lane) -> bool {
        self.0.retain(|(at, _)| now.saturating_sub(*at) < 10_000);
        let limit = match lane {
            Lane::Public => 12,
            Lane::Private => 18,
            Lane::Reply => 6,
            Lane::Client => 30,
        };
        if self.0.len() >= 36 || self.0.iter().filter(|(_, l)| *l == lane).count() >= limit {
            return false;
        }
        self.0.push_back((now, lane));
        true
    }
}

/// The glue must never fall back to an ordinary send for Encrypted.
#[derive(PartialEq, Eq)]
pub enum Send {
    Ordinary {
        content: String,
        to: Vec<CallDevice>,
    },
    Encrypted {
        content: String,
        to: CallDevice,
    },
}

enum Current {
    Hosting(Box<Table>),
    Watching(Box<State>),
}

impl Current {
    fn state(&self) -> &State {
        match self {
            Self::Hosting(t) => &t.state,
            Self::Watching(s) => s,
        }
    }
}

struct Hand {
    player: PlayerId,
    seq: u64,
    view: Value,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Rejection {
    pub number: u64,
    pub code: Refusal,
}

#[derive(Default)]
struct Delivery {
    sent_seq: u64,
    sent_at: Option<u64>,
    sent_hands: BTreeMap<PlayerId, u64>,
    /// Hands the host refused to send, with when to try again.
    held: BTreeMap<PlayerId, u64>,
    // At most one queued refusal per device.
    refusals: VecDeque<(CallDevice, Rejection)>,
    restate: bool,
    requested_at: Option<u64>,
    missing_since: Option<u64>,
    request: bool,
    hand: Option<Hand>,
    future: Option<Hand>,
    offset_ms: i64,
    last_ts: u64,
    refusal: Option<Rejection>,
    /// When the watched table's host last stated it.
    heard_at: u64,
    /// The watched table is closed only because its host fell silent.
    silent: bool,
}

pub struct Engine {
    room: String,
    own: CallDevice,
    devices: Vec<CallDevice>,
    encrypted: Vec<CallDevice>,
    factory: Factory,
    current: Option<Current>,
    number: u64,
    delivery: Delivery,
}

impl Engine {
    pub fn new(room: String, own: CallDevice, devices: Vec<CallDevice>, factory: Factory) -> Self {
        Self {
            room,
            own,
            devices,
            encrypted: vec![],
            factory,
            current: None,
            number: 0,
            delivery: Delivery {
                request: true,
                ..Delivery::default()
            },
        }
    }

    pub fn state(&self) -> Option<&State> {
        self.current.as_ref().map(Current::state)
    }

    pub fn own(&self) -> &CallDevice {
        &self.own
    }

    pub fn hosting(&self) -> bool {
        matches!(self.current, Some(Current::Hosting(_)))
    }

    pub fn can_start(&self) -> bool {
        self.hosting() && self.state().is_some_and(can_start)
    }

    pub fn join_refusal(&self) -> Option<Refusal> {
        let Some(s) = self.state() else {
            return Some(Refusal::NotAllowed);
        };
        // The guest needs keys for its actions. Only the host knows whether
        // it in turn has keys for the guest and makes the authoritative check.
        may_join(s, &self.own, self.reaches(&s.id.host)).err()
    }

    pub fn private(&self) -> Option<&Value> {
        let current = self.current.as_ref()?;
        let seat = current.state().seat(&self.own)?;
        let revision = seat.private_seq?;
        match current {
            Current::Hosting(t) => t.hand(seat.id),
            Current::Watching(_) => self
                .delivery
                .hand
                .as_ref()
                .filter(|hand| hand.player == seat.id && hand.seq == revision)
                .map(|h| &h.view),
        }
    }

    pub(crate) fn offset_ms(&self) -> i64 {
        self.delivery.offset_ms
    }
    pub(crate) fn refusal(&self) -> Option<Rejection> {
        self.delivery.refusal
    }

    /// The other devices that encrypted messages can reach.
    pub(crate) fn set_encrypted(&mut self, devices: Vec<CallDevice>) {
        if self.encrypted != devices {
            self.delivery.held.clear();
            self.encrypted = devices;
        }
    }

    /// Whether a hidden view can get to `device`. The own one needs no message, so it is
    /// reached whatever the host, which does not list it, says.
    fn reaches(&self, device: &CallDevice) -> bool {
        *device == self.own || self.encrypted.contains(device)
    }

    /// The host refused `send` when it was handed over, so nothing of it went out. A hand and
    /// the state are owed again, a request is asked again and the player hears that their
    /// command did not go. Never a reason to send a hand any other way.
    pub(crate) fn unsent(&mut self, send: &Send, now: u64) {
        let (content, secret) = match send {
            Send::Ordinary { content, .. } => (content, false),
            Send::Encrypted { content, .. } => (content, true),
        };
        let Some(message) = Message::parse(&self.room, content) else {
            return;
        };
        let current = self.current.as_ref().map(|c| &c.state().id);
        let delivery = &mut self.delivery;
        match message {
            Message::State { .. } => delivery.restate = true,
            Message::Hand {
                id, player, seq, ..
            } if current == Some(&id) && delivery.sent_hands.get(&player) == Some(&seq) => {
                delivery.sent_hands.remove(&player);
                delivery.held.insert(player, now.saturating_add(RETRY_MS));
            }
            Message::Request { .. } => delivery.request = true,
            Message::Play { id, number, .. } if current == Some(&id) && number == self.number => {
                let code = if secret {
                    Refusal::EncryptionRequired
                } else {
                    Refusal::NotAllowed
                };
                delivery.refusal = Some(Rejection { number, code });
            }
            // A refusal that does not arrive is not worth another message.
            _ => {}
        }
    }

    pub(crate) fn participants(&mut self, devices: Vec<CallDevice>, ctx: &mut Ctx<'_>) {
        self.devices = devices;
        self.delivery
            .refusals
            .retain(|(d, _)| self.devices.contains(d));
        match &mut self.current {
            Some(Current::Hosting(table)) if !self.devices.contains(&self.own) => table.close(),
            Some(Current::Hosting(table)) => table.retain(&self.devices, ctx),
            Some(Current::Watching(s)) if !self.devices.contains(&s.id.host) => {
                s.close();
                self.delivery = Delivery::default();
            }
            _ => {}
        }
    }

    pub(crate) fn tick(&mut self, ctx: &mut Ctx<'_>) {
        if let Some(Current::Hosting(t)) = &mut self.current {
            t.tick(ctx);
        }
    }

    pub(crate) fn receive(&mut self, sender: &str, content: &str, ctx: &mut Ctx<'_>) {
        let Some(message) = Message::parse(&self.room, content) else {
            return;
        };
        let verified =
            |d: &CallDevice| d.user_id == sender && *d != self.own && self.devices.contains(d);
        match message {
            Message::State {
                table,
                previous,
                ts,
            } if verified(&table.id.host) => {
                self.observe(table, previous, ts, ctx.now);
            }
            Message::Hand {
                id,
                player,
                seq,
                view,
            } if verified(&id.host) => {
                let Some(Current::Watching(s)) = &self.current else {
                    return;
                };
                if id != s.id || s.phase == Phase::Closed {
                    return;
                }
                if seq > s.seq {
                    if self
                        .delivery
                        .future
                        .as_ref()
                        .is_none_or(|old| seq > old.seq)
                    {
                        self.delivery.future = Some(Hand { player, seq, view });
                    }
                } else if s
                    .seat(&self.own)
                    .is_some_and(|p| p.id == player && p.private_seq == Some(seq))
                {
                    self.delivery.hand = Some(Hand { player, seq, view });
                }
            }
            Message::Refused { id, number, code }
                if verified(&id.host)
                    && self
                        .state()
                        .is_some_and(|s| s.id == id && s.phase != Phase::Closed)
                    && number == self.number =>
            {
                self.delivery.refusal = Some(Rejection { number, code });
            }
            Message::Play {
                id,
                from,
                number,
                command,
            } if verified(&from) => {
                let Some(Current::Hosting(t)) = &mut self.current else {
                    return;
                };
                if id != t.state.id {
                    return;
                }
                if let Err(code) =
                    t.play(&from, number, command, self.encrypted.contains(&from), ctx)
                {
                    let replies = &mut self.delivery.refusals;
                    replies.retain(|(d, _)| d != &from);
                    if replies.len() < 32 {
                        replies.push_back((from, Rejection { number, code }));
                    }
                }
            }
            Message::Request { from, missing } if verified(&from) => {
                let Some(Current::Hosting(t)) = &self.current else {
                    return;
                };
                self.delivery.restate = true;
                if let Some(seat) = t.state.seat(&from)
                    && missing.is_some()
                    && missing == seat.private_seq
                {
                    self.delivery.sent_hands.remove(&seat.id);
                }
            }
            _ => {}
        }
    }

    fn observe(&mut self, table: State, previous: u64, ts: u64, now: u64) {
        let offset_ms =
            (ts as i64 - now.min(MAX_NUMBER) as i64).clamp(-(CLOCK_MS as i64), CLOCK_MS as i64);
        // A forged far-future generation could otherwise permanently prevent
        // new tables, even after its sender leaves.
        if table.id.generation > now.saturating_add(CLOCK_MS) {
            return;
        }
        if let Some(old) = self.state()
            && table.id < old.id
        {
            return;
        }
        if let Some(old) = self.state()
            && table.id == old.id
        {
            let silent = self.delivery.silent;
            if (old.phase == Phase::Closed && !silent)
                || table.seq < old.seq
                || table.kind != old.kind
                || table.options != old.options
                || (old.phase == Phase::Running && table.phase == Phase::Lobby)
            {
                return;
            }
            if table.seq == old.seq && !silent {
                self.delivery.heard_at = now;
                if ts > self.delivery.last_ts {
                    self.delivery.offset_ms = offset_ms;
                    self.delivery.last_ts = ts;
                }
                return;
            }
            if previous > old.seq {
                self.delivery.request = true;
            }
        } else {
            // Dropping Hosting also cancels all unsent hands of the losing game.
            self.delivery = Delivery::default();
        }
        let d = &mut self.delivery;
        if d.future.as_ref().is_some_and(|h| h.seq <= table.seq) {
            d.hand = d.future.take();
        }
        if table.phase == Phase::Closed {
            d.future = None;
            d.refusal = None;
            d.request = false;
        }
        if table.seat(&self.own).and_then(|s| s.private_seq).is_none() {
            d.hand = None;
        }
        d.offset_ms = offset_ms;
        d.last_ts = ts;
        d.heard_at = now;
        d.silent = false;
        self.current = Some(Current::Watching(Box::new(table)));
    }

    pub(crate) fn command(
        &mut self,
        command: Command,
        ctx: &mut Ctx<'_>,
        budget: &mut Budget,
    ) -> Option<Send> {
        self.number = (self.number + 1).max(ctx.now).min(MAX_NUMBER);
        self.delivery.refusal = None;
        match self.apply(command, ctx, budget) {
            Ok(send) => send,
            Err(code) => {
                self.delivery.refusal = Some(Rejection {
                    number: self.number,
                    code,
                });
                None
            }
        }
    }

    fn apply(
        &mut self,
        command: Command,
        ctx: &mut Ctx<'_>,
        budget: &mut Budget,
    ) -> Result<Option<Send>, Refusal> {
        let play = match command {
            Command::Open { kind, options } => {
                if self.state().is_some_and(|s| s.phase != Phase::Closed) {
                    return Err(Refusal::NotAllowed);
                }
                if !valid_input(&options) {
                    return Err(Refusal::BadOptions);
                }
                let generation = self.state().map_or(1, |s| s.id.generation + 1).max(ctx.now);
                if generation > MAX_NUMBER {
                    return Err(Refusal::NotAllowed);
                }
                let nonce = (0..16)
                    .map(|_| char::from(b"0123456789abcdef"[(ctx.pick)(16) % 16]))
                    .collect();
                let id = TableId {
                    generation,
                    host: self.own.clone(),
                    nonce,
                };
                let mut t = Table::new(id, kind, options);
                t.play(&self.own, self.number, Play::Join, true, ctx)?;
                self.current = Some(Current::Hosting(Box::new(t)));
                self.delivery = Delivery::default();
                return Ok(None);
            }
            Command::Start {} | Command::Close {} => {
                let Some(Current::Hosting(t)) = &mut self.current else {
                    return Err(Refusal::NotAllowed);
                };
                if matches!(command, Command::Start {}) {
                    t.start(self.factory, ctx)?;
                } else {
                    t.close();
                }
                return Ok(None);
            }
            Command::Join {} => Play::Join,
            Command::Leave {} | Command::Act { .. } => {
                let player = self
                    .state()
                    .and_then(|s| s.seat(&self.own))
                    .ok_or(Refusal::NotSeated)?
                    .id;
                if let Command::Act { action } = command {
                    if !valid_input(&action) {
                        return Err(Refusal::BadAction);
                    }
                    Play::Act { player, action }
                } else {
                    Play::Leave { player }
                }
            }
            Command::Hide {} => return Ok(None),
        };
        let current = self.current.as_mut().ok_or(Refusal::NotAllowed)?;
        if let Current::Hosting(t) = current {
            t.play(&self.own, self.number, play, true, ctx)?;
            return Ok(None);
        }
        let s = current.state();
        if s.phase == Phase::Closed {
            return Err(Refusal::NotAllowed);
        }
        let host = s.id.host.clone();
        let secret = hidden(s.kind) && matches!(play, Play::Act { .. });
        if hidden(s.kind) && !matches!(play, Play::Leave { .. }) && !self.encrypted.contains(&host)
        {
            return Err(Refusal::EncryptionRequired);
        }
        let content = Message::Play {
            id: s.id.clone(),
            from: self.own.clone(),
            number: self.number,
            command: play,
        }
        .encode(&self.room)
        .ok_or(Refusal::BadAction)?;
        if !budget.take(ctx.now, Lane::Client) {
            return Err(Refusal::NotAllowed);
        }
        Ok(Some(if secret {
            Send::Encrypted { content, to: host }
        } else {
            Send::Ordinary {
                content,
                to: vec![host],
            }
        }))
    }

    fn others(&self) -> Vec<CallDevice> {
        self.devices
            .iter()
            .filter(|d| **d != self.own)
            .cloned()
            .collect()
    }

    /// Run after each event, including ticks when nothing else changed.
    pub(crate) fn flush(&mut self, now: u64, budget: &mut Budget) -> Vec<Send> {
        let mut out = vec![];
        if let Some(Current::Watching(s)) = &mut self.current
            && s.phase != Phase::Closed
            && now.saturating_sub(self.delivery.heard_at) >= SILENT_MS
        {
            s.close();
            self.delivery = Delivery {
                silent: true,
                ..Delivery::default()
            };
        }
        let Some(Current::Hosting(t)) = &self.current else {
            let missing = self
                .state()
                .and_then(|s| s.seat(&self.own))
                .and_then(|p| p.private_seq)
                .filter(|_| self.private().is_none());
            // The public announcement usually arrives just before the hand.
            // Give the original send a chance before requesting a retransmission.
            let missing = if missing.is_some() {
                let since = self.delivery.missing_since.get_or_insert(now);
                missing.filter(|_| now.saturating_sub(*since) >= 1_500)
            } else {
                self.delivery.missing_since = None;
                None
            };
            let due = self
                .delivery
                .requested_at
                .is_none_or(|at| now.saturating_sub(at) >= REQUEST_MS);
            if due && (self.delivery.request || missing.is_some()) {
                let to = self
                    .state()
                    .map_or_else(|| self.others(), |s| vec![s.id.host.clone()]);
                if !to.is_empty()
                    && let Some(content) = (Message::Request {
                        from: self.own.clone(),
                        missing,
                    })
                    .encode(&self.room)
                    && budget.take(now, Lane::Client)
                {
                    out.push(Send::Ordinary { content, to });
                    self.delivery.requested_at = Some(now);
                    self.delivery.request = false;
                }
            }
            return out;
        };
        let s = &t.state;
        let elapsed = self
            .delivery
            .sent_at
            .map_or(u64::MAX, |at| now.saturating_sub(at));
        if elapsed >= PUBLIC_MS
            && (s.seq != self.delivery.sent_seq || self.delivery.restate || elapsed >= RESTATE_MS)
        {
            let to = self.others();
            if !to.is_empty()
                && let Some(content) = (Message::State {
                    table: s.clone(),
                    previous: self.delivery.sent_seq,
                    ts: now.min(MAX_NUMBER),
                })
                .encode(&self.room)
                && budget.take(now, Lane::Public)
            {
                out.push(Send::Ordinary { content, to });
                self.delivery.sent_seq = s.seq;
                self.delivery.sent_at = Some(now);
                self.delivery.restate = false;
            }
        }
        let d = &mut self.delivery;
        // Deal only announced revisions, oldest outstanding delivery first.
        let mut pending: Vec<_> = s
            .players
            .iter()
            .filter_map(|p| {
                let seq = p.private_seq?;
                let previous = d.sent_hands.get(&p.id).copied().unwrap_or_default();
                (seq <= d.sent_seq
                    && seq != previous
                    && d.held.get(&p.id).is_none_or(|at| now >= *at)
                    && !p.belongs_to(&self.own)
                    && self.encrypted.contains(&p.device()))
                .then_some((previous, p, seq))
            })
            .collect();
        pending.sort_by_key(|(previous, _, _)| *previous);
        for (_, p, seq) in pending {
            let Some(view) = t.hand(p.id) else {
                continue;
            };
            let Some(content) = (Message::Hand {
                id: s.id.clone(),
                player: p.id,
                seq,
                view: view.clone(),
            })
            .encode(&self.room) else {
                continue;
            };
            if !budget.take(now, Lane::Private) {
                break;
            }
            out.push(Send::Encrypted {
                content,
                to: p.device(),
            });
            d.sent_hands.insert(p.id, seq);
        }
        while !d.refusals.is_empty() && budget.take(now, Lane::Reply) {
            if let Some((to, Rejection { number, code })) = d.refusals.pop_front()
                && let Some(content) = (Message::Refused {
                    id: s.id.clone(),
                    number,
                    code,
                })
                .encode(&self.room)
            {
                out.push(Send::Ordinary {
                    content,
                    to: vec![to],
                });
            }
        }
        out
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Command {
    Open { kind: GameKind, options: Value },
    Join {},
    Leave {},
    Start {},
    Act { action: Value },
    Close {},
    Hide {},
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests;
