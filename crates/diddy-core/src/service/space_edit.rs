use std::time::Duration;

use anyhow::{Context as _, bail};
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::{OwnedServerName, RoomId};
use matrix_sdk::{Client, Room};
use serde_json::{Value, json};

use super::membership::{find_room, may_add_children};
use super::{Core, CoreFuture};
use crate::child_order::{
    ChildOrder, MoveRights, SpaceMove, move_refusal, moved_join_rules, plan_move,
};

const SPACE_CHILD: &str = "m.space.child";
const SYNC_WAIT: Duration = Duration::from_secs(5);
const SYNC_POLL: Duration = Duration::from_millis(100);

/// The content that lists a room or space anew.
pub(crate) fn new_child_content(via: &[String]) -> Value {
    json!({ "via": via, "suggested": false, "auto_join": false })
}

/// `content` with `suggested` set, everything else kept. `None` if the event
/// lists nothing (any more): without servers to join through, the child is
/// not part of the space.
pub(crate) fn with_suggested(content: &Value, suggested: bool) -> Option<Value> {
    if !lists_a_child(content) {
        return None;
    }
    let mut content = content.clone();
    content["suggested"] = Value::Bool(suggested);
    Some(content)
}

/// The servers others can join `child` through: those the room itself knows,
/// else the server in its ID, else our own.
pub(crate) async fn via_for(client: &Client, child: &RoomId) -> Vec<String> {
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
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not read the space"))?;
    Ok(match event {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => raw.get_field("content")?,
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => raw.get_field("content")?,
        None => None,
    })
}

/// Whether an `m.space.child` event still lists its child.
fn lists_a_child(content: &Value) -> bool {
    content
        .get("via")
        .and_then(Value::as_array)
        .is_some_and(|via| !via.is_empty())
}

/// Everything the space lists, with what decides the order.
async fn listed_children(space: &Room) -> anyhow::Result<Vec<ChildOrder>> {
    let events = space
        .get_state_events(StateEventType::SpaceChild)
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not read the space"))?;
    Ok(events
        .into_iter()
        .filter_map(|event| {
            let RawAnySyncOrStrippedState::Sync(raw) = event else {
                return None;
            };
            let content: Value = raw.get_field("content").ok()??;
            if !lists_a_child(&content) {
                return None;
            }
            Some(ChildOrder {
                id: raw.get_field("state_key").ok()??,
                order: content
                    .get("order")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                sent: raw.get_field("origin_server_ts").ok()??,
            })
        })
        .collect())
}

/// The room's join rules as sent.
async fn join_rules(room: &Room) -> anyhow::Result<Option<Value>> {
    let event = room
        .get_state_event(StateEventType::RoomJoinRules, "")
        .await
        .map_err(crate::tasks::error)
        .context(diddy_i18n::t!("Could not read the room"))?;
    Ok(match event {
        Some(RawAnySyncOrStrippedState::Sync(raw)) => raw.get_field("content")?,
        Some(RawAnySyncOrStrippedState::Stripped(raw)) => raw.get_field("content")?,
        None => None,
    })
}

/// Waits until sync has brought back the new order of `child`. Gives up
/// quietly.
async fn wait_for_order(space: &Room, child: &str, order: &str) {
    let arrived = async {
        loop {
            let content = child_content(space, child).await.ok().flatten();
            if content.is_some_and(|content| content["order"] == order) {
                break;
            }
            crate::tasks::time::sleep(SYNC_POLL).await;
        }
    };
    let _ = crate::tasks::time::timeout(SYNC_WAIT, arrived).await;
}

async fn send_child(space: &Room, child: &str, content: Value) -> anyhow::Result<()> {
    space
        .send_state_event_raw(SPACE_CHILD, child, content)
        .await
        .map_err(|err| {
            crate::tasks::error(err).context(diddy_i18n::t!("Could not change the space"))
        })?;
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

    /// Reorders a room or sub-space, or moves it into another space, by
    /// writing the `order` of the events involved.
    pub fn move_space_child(&self, change: SpaceMove) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let from = find_room(&client, &change.from)?;
            let to = find_room(&client, &change.to)?;
            let child = change.child_id.as_str();
            let moving = change.from != change.to;

            // A room that lets the members of its space in has to name the
            // new one.
            let room = RoomId::parse(child)
                .ok()
                .and_then(|id| client.get_room(&id));
            let new_rules = match &room {
                Some(room) if moving => join_rules(room)
                    .await?
                    .and_then(|rules| moved_join_rules(&rules, &change.from, &change.to)),
                _ => None,
            };
            let edit_join_rules = match &room {
                Some(room) => room
                    .power_levels_or_default()
                    .await
                    .user_can_send_state(room.own_user_id(), StateEventType::RoomJoinRules),
                None => false,
            };
            let rights = MoveRights {
                edit_from: may_add_children(&from).await,
                edit_to: may_add_children(&to).await,
                needs_join_rules: new_rules.is_some(),
                edit_join_rules,
            };
            if let Some(refusal) = move_refusal(rights) {
                bail!(refusal);
            }

            let moved = child_content(&from, child)
                .await?
                .filter(lists_a_child)
                .context(diddy_i18n::t!(
                    "This space does not list that room any more."
                ))?;
            let writes = plan_move(&listed_children(&to).await?, child, change.after.as_deref())
                .context(diddy_i18n::t!("The space changed meanwhile. Try again."))?;
            let new_order = writes
                .iter()
                .find(|(id, _)| id == child)
                .map(|(_, order)| order.clone());
            for (id, order) in writes {
                let content = if id == child {
                    Some(moved.clone())
                } else {
                    child_content(&to, &id).await?
                };
                let Some(mut content) = content else {
                    continue;
                };
                content["order"] = Value::String(order);
                send_child(&to, &id, content).await?;
            }
            // Listed in the new space before it leaves the old one, so a
            // failure in between does not lose it.
            if moving {
                send_child(&from, child, json!({})).await?;
                if let (Some(room), Some(rules)) = (room, new_rules) {
                    room.send_state_event_raw("m.room.join_rules", "", rules)
                        .await
                        .map_err(|err| {
                            crate::tasks::error(err)
                                .context(diddy_i18n::t!("Could not change who may join"))
                        })?;
                }
            }
            // The next move is planned from what sync has told us.
            if let Some(order) = new_order {
                wait_for_order(&to, child, &order).await;
            }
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
                bail!(diddy_i18n::t!(
                    "This space does not list that room any more."
                ));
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
