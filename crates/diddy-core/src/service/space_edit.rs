//! Changing what a space lists: its `m.space.child` events, written the way
//! the previous client writes them (`nativeSpaceLobby.ts`).

use anyhow::{Context as _, anyhow, bail};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::{OwnedServerName, RoomId};
use matrix_sdk::{Client, Room};
use serde_json::{Value, json};

use super::membership::find_room;
use super::{Core, CoreFuture};

const SPACE_CHILD: &str = "m.space.child";

/// The content that lists a room or space anew.
pub(crate) fn new_child_content(via: &[String]) -> Value {
    json!({ "via": via, "suggested": false, "auto_join": false })
}

/// `content` with `suggested` set, everything else kept. `None` if the event
/// lists nothing (any more): without servers to join through, the child is
/// not part of the space.
pub(crate) fn with_suggested(content: &Value, suggested: bool) -> Option<Value> {
    let listed = content
        .get("via")
        .and_then(Value::as_array)
        .is_some_and(|via| !via.is_empty());
    if !listed {
        return None;
    }
    let mut content = content.clone();
    content["suggested"] = Value::Bool(suggested);
    Some(content)
}

/// The servers others can join `child` through: those the room itself knows,
/// else the server in its ID, else our own.
async fn via_for(client: &Client, child: &RoomId) -> Vec<String> {
    if let Some(room) = client.get_room(child)
        && let Ok(route) = room.route().await
        && !route.is_empty()
    {
        return route.iter().map(OwnedServerName::to_string).collect();
    }
    child
        .server_name()
        .or_else(|| client.user_id().map(|user| user.server_name()))
        .map(|server| vec![server.to_string()])
        .unwrap_or_default()
}

/// The content of the space's event about `child`, if it has one.
async fn child_content(space: &Room, child: &str) -> anyhow::Result<Option<Value>> {
    let event = space
        .get_state_event(StateEventType::SpaceChild, child)
        .await
        .context("Could not read the space")?;
    Ok(match event {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => raw.get_field("content")?,
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => raw.get_field("content")?,
        None => None,
    })
}

async fn send_child(space: &Room, child: &str, content: Value) -> anyhow::Result<()> {
    space
        .send_state_event_raw(SPACE_CHILD, child, content)
        .await
        .map_err(|err| anyhow!(err).context("Could not change the space"))?;
    Ok(())
}

impl Core {
    /// Lists rooms or spaces the user knows in `space_id`.
    pub fn add_space_children(&self, space_id: String, child_ids: Vec<String>) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space = find_room(&client, &space_id)?;
            for child in child_ids {
                let child = RoomId::parse(&child)?;
                let via = via_for(&client, &child).await;
                send_child(&space, child.as_str(), new_child_content(&via)).await?;
            }
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Takes a room or sub-space out of `space_id`. The room stays.
    pub fn remove_space_child(&self, space_id: String, child_id: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space = find_room(&client, &space_id)?;
            // An empty event is how a child gets removed.
            send_child(&space, &child_id, json!({})).await?;
            core.emit_room_state(&client).await;
            Ok(())
        })
    }

    /// Recommends a child of `space_id`, or stops doing so.
    pub fn set_space_child_suggested(
        &self,
        space_id: String,
        child_id: String,
        suggested: bool,
    ) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space = find_room(&client, &space_id)?;
            let content = child_content(&space, &child_id)
                .await?
                .and_then(|content| with_suggested(&content, suggested));
            let Some(content) = content else {
                bail!("This space does not list that room any more.");
            };
            send_child(&space, &child_id, content).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_child_is_not_suggested() {
        assert_eq!(
            new_child_content(&["a.org".into()]),
            json!({ "via": ["a.org"], "suggested": false, "auto_join": false })
        );
    }

    #[test]
    fn suggesting_keeps_the_rest_of_the_event() {
        let content = json!({ "via": ["a.org"], "order": "m", "org.example.extra": 1 });
        assert_eq!(
            with_suggested(&content, true),
            Some(json!({
                "via": ["a.org"],
                "order": "m",
                "org.example.extra": 1,
                "suggested": true,
            }))
        );
    }

    #[test]
    fn a_removed_child_cannot_be_suggested() {
        assert_eq!(with_suggested(&json!({}), true), None);
        assert_eq!(with_suggested(&json!({ "via": [] }), true), None);
    }
}
