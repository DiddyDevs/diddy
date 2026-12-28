//! Watching a room's call without joining it, so an incoming call can stop
//! ringing once everyone has hung up or another of our devices answered, and
//! so the room header can show who is in a call matrix-sdk cannot read.
//!
//! matrix-sdk only reads the pre-2026 membership state events, so calls in the
//! current MatrixRTC format are read here.

use std::time::Duration;

use anyhow::Result;
use diddy_rtc::members::{Format, present};
use diddy_rtc::port::CallRoom;
use matrix_sdk::sleep::sleep;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::rtc::matrix::{snapshot, watch};
use crate::view::CallMember;

/// Who is in `room`'s call in the current MatrixRTC format right now.
/// Sends nothing to the room.
///
/// matrix-sdk cannot see these calls, so this is how joining finds out that a
/// call is already running before it would start a second one beside it.
pub async fn current_call_members(room: matrix_sdk::Room) -> Result<Vec<CallMember>> {
    Ok(members(&snapshot(&room).await?).0)
}

/// The members, and how long until one of them expires.
fn members(room: &CallRoom) -> (Vec<CallMember>, Option<Duration>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let now = now.map_or(0, |now| u64::try_from(now.as_millis()).unwrap_or(u64::MAX));
    let present = present(room, now);
    let members = present.members.into_iter();
    let members = members
        .filter(|member| member.format == Format::Sticky)
        .map(|member| CallMember {
            user_id: member.user_id,
            device_id: member.device_id,
        })
        .collect();
    let changes = present.changes_at_ms;
    let changes = changes.map(|at| Duration::from_millis(at.saturating_sub(now)));
    (members, changes)
}

/// Watches the calls of rooms. Reads the store when a room changes, and asks the server nothing.
#[derive(Clone, Debug, Default)]
pub struct CallObserver;

impl CallObserver {
    /// Sends who is in `room`'s call now and after every change, until the
    /// receiver is dropped or `stop` resolves. Sends nothing to the room.
    pub async fn observe_until(
        &self,
        room: matrix_sdk::Room,
        members_out: async_channel::Sender<Vec<CallMember>>,
        stop: async_channel::Receiver<()>,
    ) -> Result<()> {
        let watch = watch(room);
        let mut newest: Option<CallRoom> = None;
        let mut told: Option<Vec<CallMember>> = None;
        loop {
            let mut changes = None;
            if let Some(room) = &newest {
                let (members, expires) = members(room);
                changes = expires;
                if told.as_ref() != Some(&members) {
                    tokio::select! {
                        biased;
                        _ = stop.recv() => return Ok(()),
                        sent = members_out.send(members.clone()) => if sent.is_err() {
                            return Ok(());
                        },
                    }
                    told = Some(members);
                }
            }
            tokio::select! {
                biased;
                _ = stop.recv() => return Ok(()),
                room = watch.rooms.recv() => match room {
                    Ok(room) => newest = Some(room),
                    Err(_) => return Ok(()),
                },
                () = sleep(changes.unwrap_or_default()), if changes.is_some() => {}
            }
        }
    }

    /// Sends who is in `room`'s call now and after every change, until the
    /// receiver is dropped. Sends nothing to the room.
    ///
    /// Dropping the future ends the subscription.
    pub async fn observe(
        &self,
        room: matrix_sdk::Room,
        members: async_channel::Sender<Vec<CallMember>>,
    ) -> Result<()> {
        let (_keep, stop) = async_channel::bounded(1);
        self.observe_until(room, members, stop).await
    }
}

/// Sends who is in `room`'s call now and after every change, until the
/// receiver is dropped. Sends nothing to the room.
///
/// Dropping the future ends the subscription.
pub async fn watch_call_members(
    room: matrix_sdk::Room,
    members: async_channel::Sender<Vec<CallMember>>,
) -> Result<()> {
    CallObserver.observe(room, members).await
}
