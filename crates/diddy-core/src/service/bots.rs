//! Asks the server what the bots of a room announced and keeps it up to date.

use std::time::Duration;

use anyhow::{Context, Result};
use matrix_sdk::ruma::RoomId;
use matrix_sdk::{Client, Room, RoomState};
use tokio::sync::watch;

use super::{Core, CoreFuture};
use crate::asked_state::Record;
use crate::bot_announcements::{Announcement, RoomBots};
use crate::bot_commands::BotCommandList;
use crate::tasks::time::{Instant, timeout};

/// How long a list that is read only once waits for the bots.
const ONCE_TIMEOUT: Duration = Duration::from_secs(5);

impl Core {
    /// The bots of a room from now on, as long as the receiver is kept.
    pub(super) fn follow_bots(&self, room: &Room) -> watch::Receiver<Record<Announcement>> {
        let bots = RoomBots::default();
        let record = self.inner.bots.follow(room.room_id(), bots);
        self.ask_for_bots(room);
        record
    }

    /// Asks the server about the room's bots, unless they are known, it is
    /// being asked, or it did not answer a moment ago.
    fn ask_for_bots(&self, room: &Room) {
        if room.state() != RoomState::Joined {
            return;
        }
        let rooms = [room.room_id().to_owned()];
        let Some(request) = self.inner.bots.ask(&rooms, Instant::now()) else {
            return;
        };
        let (core, client) = (self.clone(), room.client());
        self.spawn(async move {
            core.inner.bots.send(&client, request).await;
        });
    }

    /// After a sync response: asks again about the rooms on screen that lack
    /// something, because the response left it out or the server did not answer.
    pub(super) fn ask_for_missed_bots(&self, client: &Client) {
        for room_id in self.inner.bots.wanted(Instant::now()) {
            if let Some(room) = client.get_room(&room_id) {
                self.ask_for_bots(&room);
            }
        }
    }

    /// The commands the bots of the room announced (`dev.diddy.commands`). If
    /// the server does not answer, those that are known.
    pub fn bot_commands(&self, room_id: String) -> CoreFuture<Vec<BotCommandList>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            Ok(core.settled_bots(&room).await?.commands())
        })
    }

    /// The bots of a room that may not be the open one, for a list that is
    /// read only once. A slow server holds it up for a moment at most.
    pub(super) async fn bots_once(&self, room: &Room) -> RoomBots {
        match timeout(ONCE_TIMEOUT, self.settled_bots(room)).await {
            Ok(Ok(bots)) => bots,
            _ => self.inner.bots.known(room.room_id()),
        }
    }

    /// The bots of the room once the server has answered, or those that are
    /// known if it does not.
    async fn settled_bots(&self, room: &Room) -> Result<RoomBots> {
        let mut record = self.follow_bots(room);
        loop {
            let record = record
                .wait_for(|record| !record.is_asking())
                .await
                .context("the session has ended")?;
            if room.state() != RoomState::Joined || !record.is_wanting(Instant::now()) {
                return Ok(record.known().clone());
            }
            // Something was missed while the server was asked.
            drop(record);
            self.ask_for_bots(room);
        }
    }
}
