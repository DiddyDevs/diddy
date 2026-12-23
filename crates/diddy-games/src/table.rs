//! The authoritative table. Only its host owns a game. No private value
//! enters State, including when a hand disappears or the table closes.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::protocol::{CallDevice, Gone, Phase, Play, Seat, State, TableId, hidden};
use crate::{Ctx, Game, GameKind, PlayerId, Refusal};

pub type Factory =
    fn(GameKind, &Value, &[PlayerId], &mut Ctx<'_>) -> Result<Box<dyn Game>, Refusal>;

/// Bound the history without evicting entries that still prevent replay.
const MAX_IDENTITIES: usize = 512;

pub(crate) struct Table {
    pub state: State,
    game: Option<Box<dyn Game>>,
    ids: BTreeMap<String, PlayerId>,
    numbers: BTreeMap<CallDevice, u64>,
    hands: BTreeMap<PlayerId, Value>,
}

pub(crate) fn may_join(state: &State, device: &CallDevice, encrypted: bool) -> Result<(), Refusal> {
    if state.phase == Phase::Closed {
        return Err(Refusal::NotAllowed);
    }
    if state.players.iter().any(|p| p.user_id == device.user_id) {
        return Err(Refusal::AlreadySeated);
    }
    if state.players.len() >= *state.kind.players().end() {
        return Err(Refusal::TableFull);
    }
    if hidden(state.kind) && !encrypted {
        return Err(Refusal::EncryptionRequired);
    }
    Ok(())
}

pub(crate) fn can_start(state: &State) -> bool {
    state.phase == Phase::Lobby && state.kind.players().contains(&state.players.len())
}

impl Table {
    pub fn new(id: TableId, kind: GameKind, options: Value) -> Self {
        Self {
            state: State {
                id,
                kind,
                options,
                seq: 1,
                players: vec![],
                left: vec![],
                phase: Phase::Lobby,
                public: Value::Null,
            },
            game: None,
            ids: BTreeMap::new(),
            numbers: BTreeMap::new(),
            hands: BTreeMap::new(),
        }
    }

    pub fn start(&mut self, create: Factory, ctx: &mut Ctx<'_>) -> Result<(), Refusal> {
        if self.state.phase != Phase::Lobby {
            return Err(Refusal::NotAllowed);
        }
        if !can_start(&self.state) {
            return Err(Refusal::PlayerCount);
        }
        let players: Vec<_> = self.state.players.iter().map(|p| p.id).collect();
        self.game = Some(create(self.state.kind, &self.state.options, &players, ctx)?);
        self.state.phase = Phase::Running;
        self.changed();
        Ok(())
    }

    pub fn close(&mut self) {
        if self.state.phase != Phase::Closed {
            self.state.close();
            self.state.seq += 1;
            self.hands.clear();
            self.game = None;
        }
    }

    pub fn tick(&mut self, ctx: &mut Ctx<'_>) {
        if self.game.as_mut().is_some_and(|g| g.tick(ctx)) {
            self.changed();
        }
    }

    /// The caller has bound from.user_id to the Matrix sender. Commands are
    /// numbered across joins and leaves. A later intention supersedes an older
    /// one even if the later one was refused.
    pub fn play(
        &mut self,
        from: &CallDevice,
        number: u64,
        command: Play,
        encrypted: bool,
        ctx: &mut Ctx<'_>,
    ) -> Result<(), Refusal> {
        if self.state.phase == Phase::Closed {
            return Err(Refusal::NotAllowed);
        }
        if self.numbers.len() >= MAX_IDENTITIES && !self.numbers.contains_key(from) {
            return Err(Refusal::TableFull);
        }
        let last = self.numbers.entry(from.clone()).or_default();
        if number <= *last {
            return Ok(());
        }
        *last = number;
        match command {
            Play::Join => {
                may_join(&self.state, from, encrypted)?;
                let next = PlayerId(self.ids.len() as u32 + 1);
                let id = *self.ids.entry(from.user_id.clone()).or_insert(next);
                if let Some(game) = &mut self.game {
                    game.join(id, ctx)?;
                }
                self.state.left.retain(|p| p.id != id);
                self.state.players.push(Seat {
                    id,
                    user_id: from.user_id.clone(),
                    device_id: from.device_id.clone(),
                    private_seq: None,
                });
            }
            Play::Leave { player } | Play::Act { player, .. } => {
                if self.state.seat(from).map(|p| p.id) != Some(player) {
                    return Err(Refusal::NotSeated);
                }
                if let Play::Act { action, .. } = command {
                    let game = self.game.as_mut().ok_or(Refusal::NotAllowed)?;
                    game.act(player, &action, ctx)?;
                } else {
                    self.remove(player, ctx);
                }
            }
        }
        self.changed();
        Ok(())
    }

    pub fn retain(&mut self, devices: &[CallDevice], ctx: &mut Ctx<'_>) {
        if self.state.phase == Phase::Closed {
            return;
        }
        let gone: Vec<_> = self
            .state
            .players
            .iter()
            .filter(|p| !devices.iter().any(|d| p.belongs_to(d)))
            .map(|p| p.id)
            .collect();
        for player in gone {
            self.remove(player, ctx);
            self.changed();
        }
    }

    fn remove(&mut self, id: PlayerId, ctx: &mut Ctx<'_>) {
        if let Some(game) = &mut self.game {
            game.leave(id, ctx);
        }
        let most = *self.state.kind.players().end();
        let State { players, left, .. } = &mut self.state;
        if let Some(i) = players.iter().position(|p| p.id == id) {
            let user_id = players.remove(i).user_id;
            left.push(Gone { id, user_id });
            if left.len() > most {
                left.remove(0);
            }
        }
        self.hands.remove(&id);
    }

    pub fn hand(&self, id: PlayerId) -> Option<&Value> {
        self.hands.get(&id)
    }

    fn changed(&mut self) {
        self.state.seq += 1;
        let Some(game) = &self.game else {
            return;
        };
        self.state.public = game.public();
        for seat in &mut self.state.players {
            let view = game.private(seat.id);
            if self.hands.get(&seat.id) == view.as_ref() {
                continue;
            }
            if let Some(view) = view {
                self.hands.insert(seat.id, view);
                seat.private_seq = Some(self.state.seq);
            } else {
                self.hands.remove(&seat.id);
                seat.private_seq = None;
            }
        }
    }
}
