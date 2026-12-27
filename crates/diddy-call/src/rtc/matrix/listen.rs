//! What happens in a room: its call as it stands, the messages and redactions of a call, and the
//! keys that come.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anyhow::Result;
use diddy_rtc::names;
use diddy_rtc::port::{CallRoom, Input, Origin, RoomEvent};
use futures_util::future::join_all;
use futures_util::{StreamExt as _, pin_mut};
use matrix_sdk::deserialized_responses::EncryptionInfo;
use matrix_sdk::event_handler::EventHandlerDropGuard;
use matrix_sdk::executor::{AbortOnDrop, JoinHandleExt as _, spawn};
use matrix_sdk::ruma::UserId;
use matrix_sdk::ruma::api::client::state::get_state_event_for_key;
use matrix_sdk::ruma::events::room::encrypted::OriginalSyncRoomEncryptedEvent;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::events::{AnySyncTimelineEvent, StateEventType, ToDeviceEventType};
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::{EncryptionState, Room, SendOutsideWasm, SyncOutsideWasm};
use tokio::sync::broadcast::error::RecvError;

use super::rules::{Redactions, is_call_message, joined, redacted_by, room_event};
use super::{KeyTrust, json_of, keys, origin, patient};

/// How long a room that the store could not give is left alone.
const READ_AGAIN: Duration = Duration::from_secs(1);
/// Events that wait for the key that decrypts them.
const UNDECRYPTED_KEPT: usize = 64;

/// What a call is told, while this is held.
pub struct Listener {
    pub inputs: async_channel::Receiver<Input>,
    _tasks: [AbortOnDrop<()>; 3],
    _handler: EventHandlerDropGuard,
}

/// The call of a room as it stands, while this is held.
pub struct Watch {
    /// Now and after every change.
    pub rooms: async_channel::Receiver<CallRoom>,
    _task: AbortOnDrop<()>,
    _handler: EventHandlerDropGuard,
}

/// What the SDK's store does not say of a room.
#[derive(Default)]
struct Known {
    redactions: Redactions,
    /// Sliding sync only puts the state into the store that the SDK asks for, and slots are not
    /// among it. These come from the server and the timeline.
    slots: Vec<RoomEvent>,
}

type Shared = Arc<Mutex<Known>>;

fn lock(known: &Shared) -> MutexGuard<'_, Known> {
    known.lock().unwrap_or_else(PoisonError::into_inner)
}

/// All that the room says about its call, from the store, so without its slots. An error says
/// nothing about the room.
pub async fn snapshot(room: &Room) -> Result<CallRoom> {
    read(room, &Shared::default()).await
}

/// In the browser the SDK's errors cannot go to another thread, which `anyhow` asks of them.
fn in_words(error: matrix_sdk::Error) -> anyhow::Error {
    anyhow::anyhow!("{error}")
}

async fn read(room: &Room, known: &Shared) -> Result<CallRoom> {
    // Where it is not known, nothing may go out in clear.
    let encrypted = !matches!(
        room.latest_encryption_state().await,
        Ok(EncryptionState::NotEncrypted)
    );
    let mut events = Vec::new();
    let types = [names::STATE_MEMBER].into_iter().chain(names::SLOT.both());
    for event_type in types {
        for state in room
            .get_state_events(StateEventType::from(event_type))
            .await
            .map_err(in_words)?
        {
            let json = serde_json::to_value(&state)?;
            events.extend(room_event(&json, Origin::Cleartext));
        }
    }
    for sticky in room.sticky_events().live() {
        let Some(json) = json_of(sticky.raw()) else {
            continue;
        };
        events.push(RoomEvent {
            event_id: sticky.event_id.to_string(),
            sender: sticky.key.sender.to_string(),
            event_type: sticky.key.event_type.to_string(),
            state_key: None,
            origin_server_ts: json["origin_server_ts"].as_u64().unwrap_or_default(),
            content: json.get("content").cloned().unwrap_or_default(),
            origin: origin(sticky.encryption_info().map(|info| &**info)),
        });
    }
    {
        let known = lock(known);
        events.extend(known.slots.iter().cloned());
        events.retain(|event| !known.redactions.contains(&event.event_id));
    }
    // A slot may be in the store and known besides.
    events.sort_by(|a, b| a.event_id.cmp(&b.event_id));
    events.dedup_by(|a, b| a.event_id == b.event_id);

    let senders: BTreeSet<&str> = events.iter().map(|event| event.sender.as_str()).collect();
    let mut membership = Vec::with_capacity(senders.len());
    for sender in senders {
        let member = match UserId::parse(sender) {
            Ok(user) => room.get_member_no_sync(&user).await.map_err(in_words)?,
            Err(_) => None,
        };
        membership.push((
            sender.to_owned(),
            member.map(|member| *member.membership() == MembershipState::Join),
        ));
    }
    let joined = Some(joined(membership, room.are_members_synced()));
    Ok(CallRoom {
        encrypted,
        events,
        joined,
    })
}

/// Sends the room to `out` now and whenever it changes. `changed` tells of what the SDK's own
/// channels do not, which are subscribed here and now.
fn watch_room<T: SendOutsideWasm + 'static>(
    room: Room,
    known: Shared,
    changed: async_channel::Receiver<()>,
    out: async_channel::Sender<T>,
    wrap: impl Fn(CallRoom) -> T + SendOutsideWasm + 'static,
) -> AbortOnDrop<()> {
    let mut updates = room.client().subscribe_to_room_updates(room.room_id());
    let mut sticky = room.sticky_events().subscribe();
    spawn(async move {
        let mut last = None;
        loop {
            let failed = match read(&room, &known).await {
                Ok(now) => {
                    if last.as_ref() != Some(&now) {
                        if out.send(wrap(now.clone())).await.is_err() {
                            break;
                        }
                        last = Some(now);
                    }
                    false
                }
                Err(error) => {
                    tracing::debug!("could not read the call of {}: {error}", room.room_id());
                    true
                }
            };
            tokio::select! {
                update = updates.recv() => {
                    if matches!(update, Err(RecvError::Closed)) {
                        break;
                    }
                }
                update = sticky.recv() => {
                    if matches!(update, Err(RecvError::Closed)) {
                        break;
                    }
                }
                poked = changed.recv() => {
                    if poked.is_err() {
                        break;
                    }
                }
                () = matrix_sdk::sleep::sleep(READ_AGAIN), if failed => {}
            }
            // One look for all that has piled up.
            while updates.try_recv().is_ok() {}
            while sticky.try_recv().is_ok() {}
        }
    })
    .abort_on_drop()
}

/// Calls `handler` with every timeline event of the room that syncs from now on.
fn on_timeline(
    room: &Room,
    handler: impl Fn(Raw<AnySyncTimelineEvent>, Option<EncryptionInfo>)
    + SendOutsideWasm
    + SyncOutsideWasm
    + Clone
    + 'static,
) -> EventHandlerDropGuard {
    let client = room.client();
    let handle = client.add_room_event_handler(
        room.room_id(),
        move |raw: Raw<AnySyncTimelineEvent>, info: Option<EncryptionInfo>| {
            handler(raw, info);
            std::future::ready(())
        },
    );
    client.event_handler_drop_guard(handle)
}

/// Remembers a redaction, for the room to be read again without what it took back.
fn take_back(known: &Shared, changed: &async_channel::Sender<()>, event_id: &str) {
    lock(known).redactions.insert(event_id);
    // Full means that a look is due anyway.
    let _ = changed.try_send(());
}

/// Watches the call of a room without joining it. It takes no keys and sends nothing.
pub fn watch(room: Room) -> Watch {
    let known = Shared::default();
    let (poke, changed) = async_channel::bounded(1);
    let (out, rooms) = async_channel::unbounded();
    let handler = on_timeline(&room, {
        let known = known.clone();
        move |raw, _| {
            if let Some(json) = json_of(&raw)
                && let Some(event_id) = redacted_by(&json)
            {
                take_back(&known, &poke, event_id);
            }
        }
    });
    Watch {
        rooms,
        _task: watch_room(room, known, changed, out, |room| room),
        _handler: handler,
    }
}

/// With the room as it stands. `with_slots`: also ask the server for those, which only calls in
/// the current format need.
pub(super) async fn listen(
    room: Room,
    trust: KeyTrust,
    with_slots: bool,
) -> Result<(Listener, CallRoom)> {
    let client = room.client();
    let known = Shared::default();
    let (poke, changed) = async_channel::bounded(1);
    let (out, inputs) = async_channel::unbounded();
    let (undecrypted, to_decrypt) = async_channel::bounded(UNDECRYPTED_KEPT);

    let handler = on_timeline(&room, {
        let (out, known) = (out.clone(), known.clone());
        move |raw, info| {
            let Some(json) = json_of(&raw) else {
                return;
            };
            if json["type"] == "m.room.encrypted" {
                // It comes here again only if we decrypt it ourselves.
                let _ = undecrypted.try_send(raw);
            } else if let Some(event_id) = redacted_by(&json) {
                take_back(&known, &poke, event_id);
                let _ = out.try_send(Input::Redacted {
                    event_id: event_id.to_owned(),
                });
            } else if let Some(slot) = slot(&json) {
                lock(&known).slots.push(slot);
                let _ = poke.try_send(());
            } else if let Some(event) = message(&json, info.as_ref()) {
                let _ = out.try_send(Input::Message(event));
            }
        }
    });

    let key_messages = client.subscribe_to_custom_to_device_messages(vec![
        ToDeviceEventType::from(names::KEY),
        ToDeviceEventType::from(names::STATE_KEY),
    ]);
    let keys = spawn({
        let (client, out) = (client.clone(), out.clone());
        async move {
            pin_mut!(key_messages);
            while let Some(message) = key_messages.next().await {
                let info = message.encryption_info.as_ref();
                let Some(key) = keys::received(&client, trust, &message.raw, info).await else {
                    continue;
                };
                if out.send(Input::Key(key)).await.is_err() {
                    break;
                }
            }
        }
    })
    .abort_on_drop();

    let late = decrypt_late(room.clone(), to_decrypt, out.clone());
    if with_slots {
        let slots = slots_of(&room).await;
        lock(&known).slots.extend(slots);
    }
    let picture = read(&room, &known).await?;
    let state = watch_room(room, known, changed, out, Input::Room);
    let listener = Listener {
        inputs,
        _tasks: [keys, late, state],
        _handler: handler,
    };
    Ok((listener, picture))
}

fn slot(json: &serde_json::Value) -> Option<RoomEvent> {
    let is_slot = names::SLOT.is(json["type"].as_str()?) && json["state_key"].is_string();
    is_slot.then(|| room_event(json, Origin::Cleartext))?
}

/// The slots of the room's call under all their names. One that cannot be asked for counts as
/// missing, which keeps nobody out.
async fn slots_of(room: &Room) -> Vec<RoomEvent> {
    let ids = [names::ROOM_SLOT, names::ROOM_SLOT_MSC];
    let all = names::SLOT.both().into_iter();
    let all = all.flat_map(|name| ids.map(|id| (name, id)));
    let asked = all.map(|(event_type, id)| async move {
        let mut request = get_state_event_for_key::v3::Request::new(
            room.room_id().to_owned(),
            StateEventType::from(event_type),
            id.to_owned(),
        );
        request.format = get_state_event_for_key::v3::StateEventFormat::Event;
        let answer = room.client().send(request).with_request_config(patient());
        let json = serde_json::from_str(answer.await.ok()?.event_or_content.get()).ok()?;
        slot(&json)
    });
    join_all(asked).await.into_iter().flatten().collect()
}

fn message(json: &serde_json::Value, info: Option<&EncryptionInfo>) -> Option<RoomEvent> {
    let wanted =
        json.get("state_key").is_none() && json["type"].as_str().is_some_and(is_call_message);
    wanted.then(|| room_event(json, origin(info))).flatten()
}

/// Tries the events again whose room key had not come yet, whenever keys for the room do.
fn decrypt_late(
    room: Room,
    new: async_channel::Receiver<Raw<AnySyncTimelineEvent>>,
    out: async_channel::Sender<Input>,
) -> AbortOnDrop<()> {
    spawn(async move {
        let Some(keys) = room.client().encryption().room_keys_received_stream().await else {
            return;
        };
        pin_mut!(keys);
        let mut waiting: VecDeque<Raw<AnySyncTimelineEvent>> = VecDeque::new();
        loop {
            tokio::select! {
                event = new.recv() => {
                    let Ok(event) = event else { break };
                    // The key may have come in the meantime.
                    if !decrypted(&room, &event, &out).await {
                        if waiting.len() == UNDECRYPTED_KEPT {
                            waiting.pop_front();
                        }
                        waiting.push_back(event);
                    }
                }
                batch = keys.next() => {
                    let Some(batch) = batch else { break };
                    // After falling behind, any key may have been for us.
                    let ours = batch
                        .is_ok_and(|keys| keys.iter().all(|key| key.room_id != room.room_id()));
                    if ours {
                        continue;
                    }
                    for event in std::mem::take(&mut waiting) {
                        if !decrypted(&room, &event, &out).await {
                            waiting.push_back(event);
                        }
                    }
                }
            }
        }
    })
    .abort_on_drop()
}

/// Whether `event` is done with: it was decrypted, and passed on if a call listens for it.
async fn decrypted(
    room: &Room,
    event: &Raw<AnySyncTimelineEvent>,
    out: &async_channel::Sender<Input>,
) -> bool {
    let encrypted = event.cast_ref_unchecked::<OriginalSyncRoomEncryptedEvent>();
    let Ok(event) = room.decrypt_event(encrypted, None).await else {
        return false;
    };
    let info = event.encryption_info().map(|info| &**info);
    let Some(json) = json_of(event.raw()) else {
        return false;
    };
    if json["type"] == "m.room.encrypted" {
        return false;
    }
    if let Some(event) = message(&json, info) {
        let _ = out.send(Input::Message(event)).await;
    }
    true
}
