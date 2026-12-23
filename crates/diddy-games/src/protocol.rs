//! One JSON object per to-device event. The sender user always comes from
//! Matrix. The device is a routing hint validated against call membership.
//! The envelope and all records are closed to unknown fields. Only the game
//! can further validate options, actions and its two views.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{GameKind, PlayerId, Refusal};

pub const GAMES_EVENT: &str = "app.diddy.games";
pub(crate) const MAX_BYTES: usize = 16 * 1024;
pub(crate) const MAX_NUMBER: u64 = (1 << 53) - 1;
const MAX_INPUT: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallDevice {
    pub user_id: String,
    pub device_id: String,
}

fn identifier(s: &str) -> bool {
    (1..=255).contains(&s.len()) && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

impl CallDevice {
    pub(crate) fn valid(&self) -> bool {
        self.user_id.starts_with('@') && identifier(&self.user_id) && identifier(&self.device_id)
    }
}

/// Also the election order. New tables advance beyond every observed generation.
/// The nonce separates independent sessions even if a clock repeats.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TableId {
    pub generation: u64,
    pub host: CallDevice,
    pub nonce: String,
}

impl TableId {
    fn valid(&self) -> bool {
        self.host.valid()
            && (1..=MAX_NUMBER).contains(&self.generation)
            && self.nonce.len() == 16
            && self.nonce.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Lobby,
    Running,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    pub id: PlayerId,
    pub user_id: String,
    pub device_id: String,
    /// The public revision at which the current private view first appeared.
    pub private_seq: Option<u64>,
}

impl Seat {
    pub(crate) fn device(&self) -> CallDevice {
        CallDevice {
            user_id: self.user_id.clone(),
            device_id: self.device_id.clone(),
        }
    }

    pub(crate) fn belongs_to(&self, d: &CallDevice) -> bool {
        self.user_id == d.user_id && self.device_id == d.device_id
    }
}

/// Somebody who gave up their seat. The game may show it until the hand is over.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Gone {
    pub id: PlayerId,
    pub user_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub id: TableId,
    pub seq: u64,
    pub kind: GameKind,
    pub options: Value,
    pub phase: Phase,
    pub players: Vec<Seat>,
    /// The last ones who left, at most as many as there are seats.
    pub left: Vec<Gone>,
    pub public: Value,
}

impl State {
    pub fn seat(&self, d: &CallDevice) -> Option<&Seat> {
        self.players.iter().find(|p| p.belongs_to(d))
    }

    pub(crate) fn close(&mut self) {
        self.phase = Phase::Closed;
        for seat in &mut self.players {
            seat.private_seq = None;
        }
    }

    fn valid(&self) -> bool {
        self.id.valid()
            && (1..=MAX_NUMBER).contains(&self.seq)
            && valid_input(&self.options)
            && self.players.len() <= *self.kind.players().end()
            && self.left.len() <= *self.kind.players().end()
            && self
                .left
                .iter()
                .all(|p| p.id.0 != 0 && p.user_id.starts_with('@') && identifier(&p.user_id))
            && (self.phase != Phase::Lobby || self.public.is_null())
            && self.players.iter().enumerate().all(|(i, p)| {
                p.id.0 != 0
                    && p.device().valid()
                    && p.private_seq
                        .is_none_or(|n| self.phase == Phase::Running && (1..=self.seq).contains(&n))
                    && !self.players[..i]
                        .iter()
                        .any(|q| q.id == p.id || q.user_id == p.user_id)
            })
    }
}

pub(crate) fn hidden(kind: GameKind) -> bool {
    matches!(kind, GameKind::Poker | GameKind::LastCard)
}

pub(crate) fn valid_input(value: &Value) -> bool {
    if !value.is_object() {
        return false;
    }
    let text = value.to_string();
    text.len() <= MAX_INPUT && within_depth(&text, 12)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    v: u8,
    room_id: String,
    message: Message,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Message {
    State {
        table: State,
        /// Previous broadcast, so coalescing does not look like packet loss.
        previous: u64,
        ts: u64,
    },
    Hand {
        id: TableId,
        player: PlayerId,
        seq: u64,
        view: Value,
    },
    Request {
        from: CallDevice,
        missing: Option<u64>,
    },
    Play {
        id: TableId,
        from: CallDevice,
        number: u64,
        command: Play,
    },
    Refused {
        id: TableId,
        number: u64,
        code: Refusal,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Play {
    Join,
    Leave { player: PlayerId },
    Act { player: PlayerId, action: Value },
}

impl Message {
    pub(crate) fn encode(self, room: &str) -> Option<String> {
        let content = serde_json::to_string(&Envelope {
            v: 1,
            room_id: room.into(),
            message: self,
        })
        .ok()?;
        (content.len() <= MAX_BYTES).then_some(content)
    }

    pub(crate) fn parse(room: &str, content: &str) -> Option<Self> {
        let envelope: Envelope = decode(content)?;
        if envelope.v != 1
            || envelope.room_id != room
            || !room.starts_with('!')
            || !identifier(room)
        {
            return None;
        }
        let number_ok = |n: &u64| (1..=MAX_NUMBER).contains(n);
        let valid = match &envelope.message {
            Self::State {
                table,
                previous,
                ts,
            } => table.valid() && *previous <= table.seq && *ts <= MAX_NUMBER,
            Self::Request { from, missing } => {
                from.valid() && missing.as_ref().is_none_or(number_ok)
            }
            Self::Hand {
                id, player, seq, ..
            } => id.valid() && player.0 != 0 && number_ok(seq),
            Self::Refused { id, number, .. } => id.valid() && number_ok(number),
            Self::Play {
                id,
                from,
                number,
                command,
            } => {
                id.valid()
                    && from.valid()
                    && number_ok(number)
                    && match command {
                        Play::Join => true,
                        Play::Leave { player } => player.0 != 0,
                        Play::Act { player, action } => player.0 != 0 && valid_input(action),
                    }
            }
        };
        valid.then_some(envelope.message)
    }
}

/// Limit nesting before even entering serde's recursive deserializers on WASM.
pub(crate) fn decode<T: serde::de::DeserializeOwned>(content: &str) -> Option<T> {
    if content.len() > MAX_BYTES
        || !content.trim_start().starts_with('{')
        || !within_depth(content, 24)
    {
        return None;
    }
    serde_json::from_str(content).ok()
}

fn within_depth(content: &str, limit: u32) -> bool {
    let (mut depth, mut quoted, mut escape) = (0u32, false, false);
    for b in content.bytes() {
        match b {
            _ if escape => escape = false,
            b'\\' if quoted => escape = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'[' | b'{' => {
                depth += 1;
                if depth > limit {
                    return false;
                }
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    true
}
