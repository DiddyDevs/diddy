//! The create-space command on `Core`. The rules and the request it sends are
//! in `crate::create_space`.

use anyhow::{Context, anyhow, bail};
use matrix_sdk::ruma::api::error::ErrorKind;

use super::membership::wait_for_room;
use super::{Core, CoreFuture};
use crate::create_space::{CreateSpaceRequest, check_space_request, create_space_request};

impl Core {
    /// Creates a space and returns its room ID once the rail can show it.
    pub fn create_space(&self, request: CreateSpaceRequest) -> CoreFuture<String> {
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
            let request = create_space_request(&space)?;
            let room = match client.create_room(request).await {
                Ok(room) => room,
                Err(err) if err.client_api_error_kind() == Some(&ErrorKind::RoomInUse) => {
                    bail!("That address is already taken.")
                }
                Err(err) => return Err(anyhow!(err).context("Could not create the space.")),
            };
            // Until sync describes the room, it is not known to be a space and
            // would show up as a room.
            wait_for_room(&client, room.room_id(), false).await;
            core.emit_room_state(&client).await;
            Ok(room.room_id().to_string())
        })
    }
}
