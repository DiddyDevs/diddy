use std::collections::HashMap;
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

/// What the events of a space say once `new` stands where `old` was: the child,
/// its new content and, last, that `old` is gone. `new` takes over whether the
/// room is suggested and anything else the event of `old` says. `None` if the
/// space does not list `old`.
fn replacing_child(
    children: &[ChildOrder],
    contents: impl Fn(&str) -> Option<Value>,
    old: &str,
    new: &str,
    via: &[String],
) -> Option<Vec<(String, Value)>> {
    let mut content = contents(old).filter(lists_a_child)?;
    content["via"] = json!(via);
    let mut writes = Vec::new();
    for (id, order) in plan_move(children, new, Some(old))? {
        // It leaves anyway.
        if id == old {
            continue;
        }
        let changed = if id == new {
            Some(content.clone())
        } else {
            contents(&id)
        };
        if let Some(mut changed) = changed {
            changed["order"] = Value::String(order);
            writes.push((id, changed));
        }
    }
    writes.push((old.to_owned(), json!({})));
    Some(writes)
}

/// Lists `new` where the spaces of the user list `old`, the room it replaces:
/// no server does that. Returns what to tell the user if a space could not be
/// changed.
pub(crate) async fn replace_in_spaces(
    client: &Client,
    old: &RoomId,
    new: &RoomId,
) -> Option<String> {
    let via = via_for(client, new).await;
    let mut refused = Vec::new();
    let mut error = None;
    for space in client.joined_rooms() {
        if !space.is_space() {
            continue;
        }
        match replace_in_space(&space, old, new, &via).await {
            Ok(true) => {}
            Ok(false) => refused.push(crate::room_state::room_name(&space).await),
            Err(err) => {
                tracing::warn!("adding the new room to a space failed: {err:#}");
                error = Some(format!("{err:#}"));
            }
        }
    }
    if let Some(error) = error {
        return Some(diddy_i18n::t!(
            "Could not add the room to the space: {{error}}",
            error = error
        ));
    }
    (!refused.is_empty()).then(|| {
        diddy_i18n::t!(
            "You are not allowed to list it in {{spaces}}.",
            spaces = refused.join(", ")
        )
    })
}

/// `false` if the space lists `old` but the user may not change it.
async fn replace_in_space(
    space: &Room,
    old: &RoomId,
    new: &RoomId,
    via: &[String],
) -> anyhow::Result<bool> {
    let children = listed_children(space).await?;
    if !children.iter().any(|child| child.id == old.as_str()) {
        return Ok(true);
    }
    if !may_add_children(space).await {
        return Ok(false);
    }
    let mut contents = HashMap::new();
    for child in &children {
        if let Some(content) = child_content(space, &child.id).await? {
            contents.insert(child.id.clone(), content);
        }
    }
    let writes = replacing_child(
        &children,
        |id| contents.get(id).cloned(),
        old.as_str(),
        new.as_str(),
        via,
    );
    // The old room goes last, so a failure in between loses neither.
    for (child, content) in writes.unwrap_or_default() {
        send_child(space, &child, content).await?;
    }
    // Or the user would be shown the new room outside of the space.
    wait_for_child(space, new.as_str(), lists_a_child).await;
    Ok(true)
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

/// Waits until sync has brought back an event about `child` that `is_it`.
/// Gives up quietly.
async fn wait_for_child(space: &Room, child: &str, is_it: impl Fn(&Value) -> bool) {
    let arrived = async {
        loop {
            let content = child_content(space, child).await.ok().flatten();
            if content.is_some_and(|content| is_it(&content)) {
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
                wait_for_child(&to, child, |content| content["order"] == order.as_str()).await;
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

    /// What `replacing_child` writes in a space whose events are `contents`,
    /// sent one after the other.
    fn replaced(contents: &[(&str, Value)]) -> Option<Vec<(String, Value)>> {
        let children: Vec<_> = contents
            .iter()
            .zip(0..)
            .map(|((id, content), sent)| ChildOrder {
                id: (*id).to_owned(),
                order: content["order"].as_str().map(str::to_owned),
                sent,
            })
            .collect();
        let find = |id: &str| {
            let (_, content) = contents.iter().find(|(child, _)| *child == id)?;
            Some(content.clone())
        };
        replacing_child(&children, find, "!old", "!new", &["b.org".into()])
    }

    /// The children in the order the writes leave them in.
    fn after(contents: &[(&str, Value)], writes: &[(String, Value)]) -> Vec<String> {
        let mut all: std::collections::BTreeMap<String, (u64, Value)> = contents
            .iter()
            .zip(0..)
            .map(|((id, content), sent)| ((*id).to_owned(), (sent, content.clone())))
            .collect();
        for ((id, content), sent) in writes.iter().zip(100..) {
            all.insert(id.clone(), (sent, content.clone()));
        }
        let mut children: Vec<_> = all
            .into_iter()
            .filter(|(_, (_, content))| lists_a_child(content))
            .map(|(id, (sent, content))| ChildOrder {
                id,
                order: content["order"].as_str().map(str::to_owned),
                sent,
            })
            .collect();
        crate::child_order::sort_children(&mut children);
        children.into_iter().map(|child| child.id).collect()
    }

    #[test]
    fn an_upgraded_room_takes_the_place_of_the_old_one() {
        let via = json!(["a.org"]);
        let ordered = [
            ("!a", json!({ "via": via, "order": "a" })),
            (
                "!old",
                json!({ "via": via, "order": "b", "suggested": true, "org.example.extra": 1 }),
            ),
            ("!c", json!({ "via": via, "order": "c" })),
        ];
        let writes = replaced(&ordered).unwrap();
        assert_eq!(after(&ordered, &writes), ["!a", "!new", "!c"]);
        // Nothing but the two of them is written, the old one last.
        let ids: Vec<_> = writes.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["!new", "!old"]);
        let new = &writes[0].1;
        assert_eq!(new["via"], json!(["b.org"]));
        assert_eq!(new["suggested"], true);
        assert_eq!(new["org.example.extra"], 1);

        // Listed by when they were added: the rooms before it get an order.
        let by_age = [
            ("!first", json!({ "via": via })),
            ("!old", json!({ "via": via })),
            ("!last", json!({ "via": via })),
        ];
        let writes = replaced(&by_age).unwrap();
        assert_eq!(after(&by_age, &writes), ["!first", "!new", "!last"]);
    }

    #[test]
    fn a_space_without_the_old_room_stays_as_it_is() {
        assert_eq!(replaced(&[("!a", json!({ "via": ["a.org"] }))]), None);
        assert_eq!(replaced(&[("!old", json!({}))]), None);
    }

    #[test]
    fn a_removed_child_cannot_be_suggested() {
        assert_eq!(with_suggested(&json!({}), true), None);
        assert_eq!(with_suggested(&json!({ "via": [] }), true), None);
    }
}
