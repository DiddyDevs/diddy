//! Watching a room's call without joining it, so an incoming call can stop
//! ringing once everyone has hung up or another of our devices answered.
//!
//! matrix-sdk only reads the pre-2026 membership state events, so calls in the
//! current MatrixRTC format are only visible through the MatrixRTC SDK.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use matrix_rtc_call::RtcClient;
use matrix_rtc_call_sdk::SdkMatrixBackend;
use matrix_rtc_core::RoomOptions;
use matrix_rtc_core::compat::MembershipFormat;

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
        first = tokio::time::timeout(SNAPSHOT_TIMEOUT, receiver.recv()) => {
            Ok(first.ok().and_then(Result::ok).unwrap_or_default())
        }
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
    let client = RtcClient::new(Arc::new(SdkMatrixBackend::new(room.client())));
    let options = RoomOptions {
        format: MembershipFormat::Msc,
    };
    let rtc_room = client
        .room(room.room_id().to_string(), options)
        .await
        .map_err(|err| anyhow!("could not read the room's call state: {err}"))?;
    rtc_room.seeded().await;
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
        if members.send(current).await.is_err() || snapshots.changed().await.is_err() {
            break;
        }
    }
    rtc_room.close().await;
    Ok(())
}
