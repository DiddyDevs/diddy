//! Asks the server about a space only when [`crate::space_survey`] says so,
//! and keeps its answers in the state store.

use std::collections::HashSet;

use matrix_sdk::ruma::api::client::membership::joined_rooms;
use matrix_sdk::ruma::{OwnedDeviceId, OwnedRoomId, OwnedUserId, RoomId};
use matrix_sdk::{Client, Room, RoomState};
use tracing::debug;
use web_time::{SystemTime, UNIX_EPOCH};

use crate::profile::is_options_room;
use crate::space_survey::{OpenChild, SpaceSurvey};

const KEY: &[u8] = b"app.diddy.space_survey";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// What a session knows about the rooms below its spaces. Behind one lock, so
/// that two who look at once ask only once.
#[derive(Default)]
pub(crate) struct Surveyed {
    /// Whose this is: another sign-in starts over. Signing out does not wait
    /// for the lock, which a slow request can hold.
    session: Option<(OwnedUserId, OwnedDeviceId)>,
    /// `None` until read from the state store.
    survey: Option<SpaceSurvey>,
    unsaved: bool,
    /// The rooms the server says the user is in, for those sync has not
    /// brought yet. Asked for once.
    joined: Option<HashSet<OwnedRoomId>>,
}

/// The children of `space` in the store that `closed` does not settle; `None`
/// when they could not be read.
async fn open_children(
    client: &Client,
    space: &Room,
    closed: impl Fn(&str, Option<RoomState>) -> bool,
) -> Option<Vec<OpenChild>> {
    let children = crate::room_state::read_space_children(space).await?;
    let open = children.into_iter().filter_map(|child| {
        let state = RoomId::parse(&child.id)
            .ok()
            .and_then(|id| client.get_room(&id))
            .map(|room| room.state());
        (child.id != space.room_id().as_str() && !closed(&child.id, state)).then(|| OpenChild {
            invited: state == Some(RoomState::Invited),
            id: child.id,
            sent: child.sent,
        })
    });
    Some(open.collect())
}

impl Surveyed {
    async fn survey(&mut self, client: &Client) -> &mut SpaceSurvey {
        let session = client
            .user_id()
            .zip(client.device_id())
            .map(|(user, device)| (user.to_owned(), device.to_owned()));
        if self.session != session {
            *self = Self {
                session,
                ..Self::default()
            };
        }
        if self.survey.is_none() {
            let stored = client.state_store().get_custom_value(KEY).await;
            self.survey = stored
                .ok()
                .flatten()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        }
        self.survey.get_or_insert_default()
    }

    /// Whether the user is in `room_id`: by what sync has brought, or else by
    /// the server's list, if that was needed.
    pub(crate) fn is_joined(&self, client: &Client, room_id: &str) -> bool {
        let Ok(id) = RoomId::parse(room_id) else {
            return false;
        };
        match client.get_room(&id) {
            Some(room) => room.state() == RoomState::Joined,
            None => self.joined.as_ref().is_some_and(|ids| ids.contains(&id)),
        }
    }

    /// Whether the server has to be asked about `space`: `None` when nothing
    /// below it can be news, otherwise the children as they are now, to hand to
    /// [`Self::answered`] with the answer.
    pub(crate) async fn question(
        &mut self,
        client: &Client,
        space: &Room,
        closed: impl Fn(&str, Option<RoomState>) -> bool,
        wanted: impl Fn(&str) -> bool,
    ) -> Option<Vec<OpenChild>> {
        // Without the children there is nothing to go by: ask.
        let Some(mut open) = open_children(client, space, closed).await else {
            return Some(Vec::new());
        };
        let id = space.room_id().as_str();
        let now = now_ms();
        if !self.survey(client).await.must_ask(id, &open, &wanted, now) {
            return None;
        }
        // Not synced yet is not the same as not joined: right after signing in
        // most rooms of a large account are still on their way.
        let unsynced = |child: &OpenChild| {
            RoomId::parse(&child.id).is_ok_and(|id| client.get_room(&id).is_none())
        };
        if open.iter().any(unsynced) {
            if self.joined.is_none() {
                match client.send(joined_rooms::v3::Request::new()).await {
                    Ok(response) => {
                        self.joined = Some(response.joined_rooms.into_iter().collect());
                    }
                    Err(err) => debug!("listing the joined rooms failed: {err:#}"),
                }
            }
            open.retain(|child| !self.is_joined(client, &child.id));
            if !self.survey(client).await.must_ask(id, &open, &wanted, now) {
                return None;
            }
        }
        Some(open)
    }

    /// The children to hand to [`Self::answered`] with an answer that is asked
    /// for whatever is known.
    pub(crate) async fn snapshot(
        &mut self,
        client: &Client,
        space: &Room,
        closed: impl Fn(&str, Option<RoomState>) -> bool,
    ) -> Vec<OpenChild> {
        open_children(client, space, closed)
            .await
            .unwrap_or_default()
    }

    /// Keeps an answer of `/hierarchy` about `space`: every room of it as
    /// (id, name, topic). `asked` is what [`Self::question`] returned.
    pub(crate) async fn answered<'a>(
        &mut self,
        client: &Client,
        space: &RoomId,
        asked: &[OpenChild],
        rooms: impl Iterator<Item = (&'a str, Option<&'a str>, Option<&'a str>)>,
    ) {
        let mut listed = HashSet::new();
        let mut diddy = Vec::new();
        for (id, name, topic) in rooms {
            listed.insert(id);
            if id != space.as_str() && is_options_room(name, topic) && !self.is_joined(client, id) {
                diddy.push(id.to_owned());
            }
        }
        let survey = self.survey(client).await;
        survey.answered(
            space.as_str(),
            asked,
            |id| listed.contains(id),
            diddy,
            now_ms(),
        );
        self.unsaved = true;
    }

    /// See [`SpaceSurvey::lists_diddy_room`].
    pub(crate) async fn lists_diddy_room(
        &mut self,
        client: &Client,
        space: &Room,
        closed: impl Fn(&str, Option<RoomState>) -> bool,
    ) -> bool {
        let Some(open) = open_children(client, space, closed).await else {
            return false;
        };
        let id = space.room_id().as_str();
        self.survey(client)
            .await
            .lists_diddy_room(id, &open, now_ms())
    }

    /// Forgets the spaces that are not in `joined` and writes what is new.
    pub(crate) async fn save(&mut self, client: &Client, joined: &[Room]) {
        let survey = self.survey(client).await;
        let forgot = survey.retain(|space| joined.iter().any(|room| room.room_id() == space));
        if !forgot && !self.unsaved {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(self.survey(client).await) else {
            return;
        };
        match client
            .state_store()
            .set_custom_value_no_read(KEY, bytes)
            .await
        {
            Ok(()) => self.unsaved = false,
            Err(err) => debug!("keeping what is known of the spaces failed: {err:#}"),
        }
    }
}
