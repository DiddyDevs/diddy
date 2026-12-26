//! Watching a room's call without joining it, so an incoming call can stop
//! ringing once everyone has hung up or another of our devices answered, and
//! so the room header can show who is in a call matrix-sdk cannot read.
//!
//! matrix-sdk only reads the pre-2026 membership state events, so calls in the
//! current MatrixRTC format are only visible through the MatrixRTC SDK.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use matrix_rtc_call::RtcClient;
use matrix_rtc_core::RoomOptions;
use matrix_rtc_core::compat::MembershipFormat;
use matrix_rtc_matrix_sdk::SdkMatrixBackend;
use matrix_sdk::timeout::timeout;

use crate::session::SLOT_ID;
use crate::view::CallMember;

/// How long [`current_call_members`] waits for the room's state before it
/// reports that nobody is there.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(5);

/// Who is in `room`'s call in the current MatrixRTC format right now.
/// Sends nothing to the room.
///
/// matrix-sdk cannot see these calls, so this is how joining finds out that a
/// call is already running before it would start a second one beside it.
pub async fn current_call_members(room: matrix_sdk::Room) -> Result<Vec<CallMember>> {
    let (sender, receiver) = async_channel::bounded(1);
    // The first snapshot is all we need; dropping the future detaches.
    let watch = watch_call_members(room, sender);
    tokio::select! {
        result = watch => {
            result?;
            Ok(Vec::new())
        }
        first = timeout(receiver.recv(), SNAPSHOT_TIMEOUT) => {
            Ok(first.ok().and_then(Result::ok).unwrap_or_default())
        }
    }
}

/// Watches the calls of many rooms over one MatrixRTC client, so a single
/// to-device subscription and one state backend serve them all.
///
/// Creating it does no I/O. Cloning is cheap and shares the one client.
#[derive(Clone)]
pub struct CallObserver {
    client: Arc<RtcClient<SdkMatrixBackend>>,
}

#[cfg_attr(target_family = "wasm", allow(clippy::arc_with_non_send_sync))]
impl CallObserver {
    /// Observes over `client`'s own Matrix connection.
    pub fn new(client: matrix_sdk::Client) -> Self {
        Self {
            client: Arc::new(RtcClient::new(Arc::new(SdkMatrixBackend::new(client)))),
        }
    }

    /// Sends who is in `room`'s call now and after every change, until the
    /// receiver is dropped or `stop` resolves. Sends nothing to the room.
    ///
    /// Closing `stop` (or sending on it) ends the observation and closes the
    /// `RtcRoom` cleanly so the shared `RtcClient` does not retain its
    /// subscription.
    pub async fn observe_until(
        &self,
        room: matrix_sdk::Room,
        members: async_channel::Sender<Vec<CallMember>>,
        stop: async_channel::Receiver<()>,
    ) -> Result<()> {
        let options = RoomOptions {
            format: MembershipFormat::Msc,
        };
        let rtc_room = self
            .client
            .room(room.room_id().to_string(), options)
            .await
            .map_err(|err| anyhow!("could not read the room's call state: {err}"))?;
        let seeded = tokio::select! {
            biased;
            _ = stop.recv() => false,
            () = rtc_room.seeded() => true,
        };
        if seeded {
            let mut snapshots = rtc_room.observe(SLOT_ID).await;
            loop {
                let current = snapshots
                    .borrow_and_update()
                    .iter()
                    .map(|member| CallMember {
                        user_id: member.sender.clone(),
                        device_id: member.origin.sender_device_id().map(str::to_owned),
                    })
                    .collect();
                let sent = tokio::select! {
                    biased;
                    _ = stop.recv() => false,
                    res = members.send(current) => res.is_ok(),
                };
                if !sent {
                    break;
                }
                let changed = tokio::select! {
                    biased;
                    _ = stop.recv() => false,
                    res = snapshots.changed() => res.is_ok(),
                };
                if !changed {
                    break;
                }
            }
        }
        rtc_room.close().await;
        Ok(())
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
    CallObserver::new(room.client())
        .observe(room, members)
        .await
}
