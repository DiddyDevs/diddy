//! Whether a new room list says only that something happened in the rooms: most do, one after each
//! message anywhere, and little of what is on screen shows that.

use diddy_core::RoomSummary;

/// Whether the same rooms as before differ in nothing but their last message, its time and their
/// unread counts.
pub fn only_activity(before: &[RoomSummary], after: &[RoomSummary]) -> bool {
    if before.len() != after.len() {
        return false;
    }
    // A message moves its room to the top, so most of them are one place further down.
    let mut others = None;
    before.iter().zip(after).all(|(at, room)| {
        if at.id == room.id {
            return same_room(at, room);
        }
        others
            .get_or_insert_with(|| {
                before
                    .iter()
                    .map(|room| (room.id.as_str(), room))
                    .collect::<std::collections::HashMap<_, _>>()
            })
            .get(room.id.as_str())
            .is_some_and(|known| same_room(known, room))
    })
}

/// Whether they agree in everything that is not activity. A new field has to be sorted in here.
fn same_room(before: &RoomSummary, after: &RoomSummary) -> bool {
    let RoomSummary {
        id,
        name,
        is_direct,
        unread_notifications: _,
        unread_highlights: _,
        recency: _,
        parent_space_ids,
        dm_user_id,
        dm_display_name,
        dm_avatar_url,
        avatar_url,
        notification_level,
        topic,
        member_count,
        is_encrypted,
        is_public,
        is_call_room,
        is_favourite,
        is_closed,
        is_replaced,
        latest: _,
        alias,
    } = after;
    before.id == *id
        && before.name == *name
        && before.is_direct == *is_direct
        && before.parent_space_ids == *parent_space_ids
        && before.dm_user_id == *dm_user_id
        && before.dm_display_name == *dm_display_name
        && before.dm_avatar_url == *dm_avatar_url
        && before.avatar_url == *avatar_url
        && before.notification_level == *notification_level
        && before.topic == *topic
        && before.member_count == *member_count
        && before.is_encrypted == *is_encrypted
        && before.is_public == *is_public
        && before.is_call_room == *is_call_room
        && before.is_favourite == *is_favourite
        && before.is_closed == *is_closed
        && before.is_replaced == *is_replaced
        && before.alias == *alias
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str) -> RoomSummary {
        RoomSummary {
            id: id.to_owned(),
            name: id.to_uppercase(),
            recency: Some(1),
            ..RoomSummary::default()
        }
    }

    #[test]
    fn a_message_moves_its_room_up_and_counts() {
        let before = [room("a"), room("b"), room("c")];
        let mut after = [room("c"), room("a"), room("b")];
        after[0].recency = Some(9);
        after[0].unread_notifications = 1;
        after[0].unread_highlights = 1;
        assert!(only_activity(&before, &after));
        assert!(only_activity(&before, &before));
        assert!(only_activity(&[], &[]));
    }

    #[test]
    fn everything_else_is_more_than_activity() {
        let before = [room("a"), room("b")];
        let changed = |change: fn(&mut RoomSummary)| {
            let mut after = [room("b"), room("a")];
            change(&mut after[1]);
            after
        };
        for change in [
            (|room| room.name = "New".into()) as fn(&mut RoomSummary),
            |room| room.topic = Some("New".into()),
            |room| room.avatar_url = Some("mxc://new".into()),
            |room| room.member_count = 3,
            |room| room.is_closed = true,
            |room| room.is_favourite = true,
            |room| room.notification_level = diddy_core::NotificationLevel::Mute,
            |room| room.parent_space_ids = vec!["!space".into()],
            |room| room.id = "new".into(),
        ] {
            assert!(!only_activity(&before, &changed(change)));
        }
        assert!(!only_activity(&before, &before[..1]));
        assert!(!only_activity(&before[..1], &before));
    }
}
