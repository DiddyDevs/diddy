//! Incoming calls, connected to the client: listens for invitations, keeps
//! each until it is answered, declined, dismissed or lapses, and tells the UI
//! with [`CoreEvent::IncomingCall`] and [`CoreEvent::IncomingCallEnded`].
//!
//! The rules are in `incoming_call.rs`.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use web_time::{Duration, UNIX_EPOCH};

use crate::tasks::task::AbortHandle;
use anyhow::Context as _;
use diddy_call::CallMember;
use diddy_rtc::ring::{self, MAX_LIFETIME_MS, Notification, Signal, decline_event};
use diddy_rtc::view::Intent;
use matrix_sdk::ruma::events::AnySyncTimelineEvent;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{MilliSecondsSinceUnixEpoch, OwnedEventId, OwnedUserId, RoomId};
use matrix_sdk::{Client, Room, RoomState};
use serde::Deserialize;
use serde_json::Value;
use tracing::info;

use crate::call::is_one_to_one;
use crate::events::CoreEvent;
use crate::incoming_call::{
    self, EndReason, IncomingCall, IncomingCallKind, Pending, PendingCalls,
};
use crate::notifications::{NAME_LIMIT, single_line};
use crate::service::{Core, CoreFuture};

const ENCRYPTED_EVENT_TYPE: &str = "m.room.encrypted";

/// How long to wait between attempts to decrypt a fresh event. Room keys come
/// over a second sync connection, so an invite can overtake its key.
const DECRYPT_RETRIES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];

#[derive(Default)]
pub(crate) struct IncomingCalls(Mutex<State>);

#[derive(Default)]
struct State {
    pending: PendingCalls,
    /// Each pending call's expiry timer and membership watcher.
    watchers: HashMap<String, AbortHandle>,
    /// Who is in the calls on offer in the current format, by room.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    current_members: HashMap<String, Vec<CallMember>>,
    /// The room this device is joining; invitations to it are moot.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    joining: Option<String>,
}

impl IncomingCalls {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Deserialize)]
struct CallEvent {
    #[serde(rename = "type")]
    event_type: String,
    event_id: OwnedEventId,
    sender: OwnedUserId,
    origin_server_ts: u64,
    #[serde(default)]
    content: Value,
}

impl Core {
    /// Declines the incoming call in `room_id`, telling the caller (MSC4310)
    /// if they are ringing us.
    pub fn decline_call(&self, room_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let Some(pending) = core.end_incoming_call(&room_id, None, EndReason::Declined) else {
                return Ok(());
            };
            // A group's notification is not a question, so it gets no answer.
            if pending.kind != IncomingCallKind::Ring {
                return Ok(());
            }
            let client = core.client().await?;
            let room = client
                .get_room(&RoomId::parse(&room_id)?)
                .context("unknown room")?;
            // The caller may have sent the invitation in more than one shape,
            // and what they listen for is a decline of the one they track.
            let mut sent = Ok(());
            for event_id in pending.event_ids() {
                let decline = decline_event(event_id);
                let send = room.send_raw(&decline.event_type, decline.content);
                if let Err(err) = send.await {
                    sent = Err(err);
                }
            }
            sent.map_err(crate::tasks::error).context(diddy_i18n::t!(
                "Could not tell the caller that you declined."
            ))?;
            Ok(())
        })
    }

    /// Stops offering the incoming call in `room_id` here, without answering:
    /// the caller and our other devices keep ringing.
    pub fn dismiss_incoming_call(&self, room_id: &str) {
        self.end_incoming_call(room_id, None, EndReason::Dismissed);
    }

    pub(crate) fn register_incoming_call_handler(&self, client: &Client) {
        let core = self.downgrade();
        client.add_event_handler(move |event: Raw<AnySyncTimelineEvent>, room: Room| {
            let core = core.clone();
            async move {
                let Some(core) = core.upgrade() else {
                    return;
                };
                if room.state() != RoomState::Joined {
                    return;
                }
                match event.get_field::<String>("type") {
                    Ok(Some(kind)) if ring::is_signal(&kind) => {
                        core.on_call_event(&room, &event).await;
                    }
                    Ok(Some(kind)) if kind == ENCRYPTED_EVENT_TYPE => {
                        core.retry_undecrypted_event(room, &event);
                    }
                    _ => {}
                }
            }
        });
    }

    async fn on_call_event(&self, room: &Room, raw: &Raw<AnySyncTimelineEvent>) {
        let Ok(event) = raw.deserialize_as_unchecked::<CallEvent>() else {
            return;
        };
        let Some(signal) = ring::read(&event.event_type, &event.content) else {
            return;
        };
        let room_id = room.room_id().as_str();
        match signal {
            Signal::Notification(invite) => self.on_invite(room, &event, invite).await,
            Signal::Withdrawn => self.update_incoming_call(room_id, |pending| {
                pending
                    .withdrawn(room_id, event.sender.as_str(), event.origin_server_ts)
                    .map(|_| EndReason::CallEnded)
            }),
            // The caller's call handles the other side's declines; here only our
            // own matter.
            Signal::Declined { event_id } if event.sender == room.own_user_id() => {
                self.update_incoming_call(room_id, |pending| {
                    pending
                        .declined_elsewhere(room_id, &event_id)
                        .map(|_| EndReason::AnsweredElsewhere)
                });
            }
            Signal::Declined { .. } => {}
        }
    }

    async fn on_invite(&self, room: &Room, event: &CallEvent, invite: Notification) {
        let now = now_ms();
        let Some(expires_at) = incoming_call::live_invite_for_us(
            &invite,
            event.sender.as_str(),
            room.own_user_id().as_str(),
            event.origin_server_ts,
            now,
        ) else {
            return;
        };
        if self.is_room_muted(room.room_id()).await {
            return;
        }

        // All from the local store, so sync does not wait on the server.
        let room_id = room.room_id().as_str();
        let is_direct = room.is_direct().await.unwrap_or(false);
        let members = room.active_members_count();
        let kind = incoming_call::incoming_kind(invite.kind, is_direct, members);
        let member = room.get_member_no_sync(&event.sender).await.ok().flatten();
        let caller_name = crate::visible_text::clean_name(
            member.as_ref().and_then(|member| member.display_name()),
        )
        .unwrap_or_else(|| event.sender.to_string());
        let room_name = if kind == IncomingCallKind::Ring || is_one_to_one(is_direct, members) {
            None
        } else {
            let name = crate::room_state::room_name(room).await;
            Some(single_line(&name, NAME_LIMIT))
        };
        let call = IncomingCall {
            room_id: room_id.to_owned(),
            kind,
            caller_id: event.sender.to_string(),
            caller_name: single_line(&caller_name, NAME_LIMIT),
            caller_avatar_url: member
                .as_ref()
                .and_then(|member| member.avatar_url())
                .map(ToString::to_string),
            room_name,
            video: invite.intent == Some(Intent::Video),
            expires_at: UNIX_EPOCH + Duration::from_millis(expires_at),
        };
        let pending = Pending {
            event_id: event.event_id.to_string(),
            sent_at_ms: event.origin_server_ts,
            also: Vec::new(),
            caller_id: event.sender.to_string(),
            kind,
            legacy_format: invite.kind.is_some(),
            others_seen: false,
        };

        {
            let mut state = self.calls().incoming.lock();
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            if state.joining.as_deref() == Some(room_id) {
                return;
            }
            if self.is_in_call(room_id) || !state.pending.offer(room_id, pending.clone()) {
                return;
            }
            if let Some(old) = state.watchers.remove(room_id) {
                old.abort();
            }
            info!(room = room_id, ?kind, "incoming call");
            self.emit(CoreEvent::IncomingCall(call));
            // It cannot end the call before we release the lock.
            let watcher = self.spawn(self.clone().watch_incoming_call(
                room.clone(),
                pending,
                Duration::from_millis(expires_at.saturating_sub(now)),
            ));
            state
                .watchers
                .insert(room_id.to_owned(), watcher.abort_handle());
        }
        // The caller may already be listed, and the next change may be them
        // leaving.
        self.follow_legacy_call_members(room);
    }

    /// Ends a pending call when it lapses and, meanwhile, follows who is in it.
    async fn watch_incoming_call(self, room: Room, pending: Pending, remaining: Duration) {
        let members = async {
            // Those in the legacy format are followed by `watch_room_calls`. The invitation does
            // not say in which one the call is.
            #[cfg(any(feature = "livekit", target_family = "wasm"))]
            self.follow_call_members(&room).await;
            std::future::pending::<()>().await
        };
        tokio::select! {
            () = crate::tasks::time::sleep(remaining) => {}
            () = members => {}
        }
        self.end_incoming_call(
            room.room_id().as_str(),
            Some(&pending.event_id),
            EndReason::Expired,
        );
    }

    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    async fn follow_call_members(&self, room: &Room) {
        let (sender, receiver) = async_channel::unbounded();
        let watch = diddy_call::observe::watch_call_members(room.clone(), sender);
        let apply = async {
            while let Ok(members) = receiver.recv().await {
                let room_id = room.room_id().to_string();
                let mut state = self.calls().incoming.lock();
                state.current_members.insert(room_id, members);
                drop(state);
                self.on_call_members(room);
            }
        };
        let (watched, ()) = tokio::join!(watch, apply);
        if let Err(err) = watched {
            // The invitation still lapses on its own.
            tracing::warn!("watching the incoming call failed: {err:#}");
        }
    }

    /// Applies the legacy-format membership of `room`, which matrix-sdk tracks,
    /// to a pending call.
    pub(crate) fn follow_legacy_call_members(&self, room: &Room) {
        let calls = self.calls();
        let is_pending = {
            let state = calls.incoming.lock();
            state.pending.get(room.room_id().as_str()).is_some()
        };
        if is_pending {
            self.on_call_members(room);
        }
    }

    /// Who is in the call changed, in one format or the other.
    fn on_call_members(&self, room: &Room) {
        #[cfg_attr(
            not(any(feature = "livekit", target_family = "wasm")),
            allow(unused_mut)
        )]
        let mut members = legacy_call_members(room);
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        {
            let state = self.calls().incoming.lock();
            let current = state.current_members.get(room.room_id().as_str());
            members.extend(current.into_iter().flatten().cloned());
        }
        let client = room.client();
        let Some(device_id) = client.device_id() else {
            return;
        };
        let room_id = room.room_id().as_str();
        self.update_incoming_call(room_id, |pending| {
            pending.members_changed(
                room_id,
                &members,
                room.own_user_id().as_str(),
                device_id.as_str(),
            )
        });
    }

    fn retry_undecrypted_event(&self, room: Room, raw: &Raw<AnySyncTimelineEvent>) {
        let (Ok(Some(event_id)), Ok(Some(sent_at))) = (
            raw.get_field::<OwnedEventId>("event_id"),
            raw.get_field::<u64>("origin_server_ts"),
        ) else {
            return;
        };
        // Anything older cannot be ringing any more.
        if now_ms().saturating_sub(sent_at) > MAX_LIFETIME_MS {
            return;
        }
        let core = self.clone();
        self.spawn(async move {
            for delay in DECRYPT_RETRIES {
                crate::tasks::time::sleep(delay).await;
                let Ok(event) = room.event(&event_id, None).await else {
                    continue;
                };
                match event.raw().get_field::<String>("type") {
                    Ok(Some(kind)) if kind == ENCRYPTED_EVENT_TYPE => continue,
                    Ok(Some(kind)) if ring::is_signal(&kind) => {
                        core.on_call_event(&room, event.raw()).await;
                    }
                    _ => {}
                }
                break;
            }
        });
    }

    /// Called as this device starts joining the call in `room_id`: stops
    /// offering it and returns the invitation being answered, if any.
    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    pub(crate) fn begin_joining_call(&self, room_id: &str) -> Option<Pending> {
        self.calls().incoming.lock().joining = Some(room_id.to_owned());
        self.end_incoming_call(room_id, None, EndReason::Joined)
    }

    #[cfg(any(feature = "livekit", target_family = "wasm"))]
    pub(crate) fn finish_joining_call(&self) {
        self.calls().incoming.lock().joining = None;
    }

    pub(crate) fn clear_incoming_calls(&self) {
        let mut state = self.calls().incoming.lock();
        for (_, watcher) in state.watchers.drain() {
            watcher.abort();
        }
        state.pending.clear();
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        state.current_members.clear();
    }

    fn end_incoming_call(
        &self,
        room_id: &str,
        event_id: Option<&str>,
        reason: EndReason,
    ) -> Option<Pending> {
        let mut state = self.calls().incoming.lock();
        let ended = state.pending.end(room_id, event_id)?;
        self.incoming_call_over(&mut state, room_id, reason);
        Some(ended)
    }

    /// Runs a state change and, if it ended the room's call, reports that.
    fn update_incoming_call(
        &self,
        room_id: &str,
        change: impl FnOnce(&mut PendingCalls) -> Option<EndReason>,
    ) {
        let mut state = self.calls().incoming.lock();
        if let Some(reason) = change(&mut state.pending) {
            self.incoming_call_over(&mut state, room_id, reason);
        }
    }

    fn incoming_call_over(&self, state: &mut State, room_id: &str, reason: EndReason) {
        if let Some(watcher) = state.watchers.remove(room_id) {
            // May be the task running this; it has nothing left to await.
            watcher.abort();
        }
        #[cfg(any(feature = "livekit", target_family = "wasm"))]
        state.current_members.remove(room_id);
        info!(room = room_id, ?reason, "incoming call over");
        self.emit(CoreEvent::IncomingCallEnded {
            room_id: room_id.to_owned(),
        });
    }
}

/// Who is in the room's call by matrix-sdk's reading of the legacy membership
/// state, which names users only.
fn legacy_call_members(room: &Room) -> Vec<CallMember> {
    let own_user = room.own_user_id();
    // A leftover of this device's must not look like another device answering.
    let this_device_listed = room
        .client()
        .device_id()
        .is_some_and(|device| room.is_device_in_active_room_call(own_user, device));
    room.active_room_call_participants()
        .into_iter()
        .filter(|user| !(this_device_listed && user == own_user))
        .map(|user| CallMember {
            user_id: user.to_string(),
            device_id: None,
        })
        .collect()
}

fn now_ms() -> u64 {
    MilliSecondsSinceUnixEpoch::now().get().into()
}
