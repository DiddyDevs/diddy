//! The create-space command on `Core`. The rules and the request it sends are
//! in `crate::create_space`.

use anyhow::{Context, anyhow, bail};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::InitialStateEvent;
use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
use matrix_sdk::ruma::events::space::parent::SpaceParentEventContent;
use tracing::warn;

use super::membership::{find_room, may_add_children, wait_for_room};
use super::{Core, CoreFuture};
use crate::create_space::{CreateSpaceRequest, check_space_request, create_space_request};
use crate::membership::CreatedRoom;

impl Core {
    /// Creates a space, lists it in its parent if it has one, and returns
    /// once the rail can show it.
    pub fn create_space(&self, request: CreateSpaceRequest) -> CoreFuture<CreatedRoom> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let server = client
                .user_id()
                .context("not logged in")?
                .server_name()
                .to_owned();
            let space =
                check_space_request(&request, server.as_str()).map_err(|err| anyhow!(err))?;
            let parent = match &request.parent_id {
                Some(id) => Some(find_room(&client, id)?),
                None => None,
            };
            // Asked before anything is created, so a refusal leaves nothing
            // behind.
            if let Some(parent) = &parent
                && !may_add_children(parent).await
            {
                bail!(diddy_i18n::t!(
                    "You are not allowed to add spaces to this space."
                ));
            }
            let mut request =
                create_space_request(&space, request.parent_id.as_deref(), &request.options)?;
            if let Some(parent) = &parent {
                let mut content = SpaceParentEventContent::new(vec![server.clone()]);
                content.canonical = true;
                request.initial_state.push(
                    InitialStateEvent::new(parent.room_id().to_owned(), content).to_raw_any(),
                );
            }
            let room = match client.create_room(request).await {
                Ok(room) => room,
                Err(err) if err.client_api_error_kind() == Some(&ErrorKind::RoomInUse) => {
                    bail!(diddy_i18n::t!("That address is already taken."))
                }
                Err(err) => {
                    return Err(crate::tasks::error(err)
                        .context(diddy_i18n::t!("Could not create the space.")));
                }
            };
            // The space exists from here on, so a failure is only reported.
            let mut space_error = None;
            if let Some(parent) = &parent
                && let Err(err) = parent
                    .send_state_event_for_key(
                        room.room_id(),
                        SpaceChildEventContent::new(vec![server]),
                    )
                    .await
            {
                warn!("adding the space to its parent failed: {err:#}");
                space_error = Some(diddy_i18n::t!(
                    "Could not add the new space: {{error}}",
                    error = err
                ));
            }
            // Until sync describes the room, it is not known to be a space and
            // would show up as a room.
            wait_for_room(&client, room.room_id(), false).await;
            core.emit_room_state(&client).await;
            Ok(CreatedRoom {
                room_id: room.room_id().to_string(),
                space_error,
            })
        })
    }
}
