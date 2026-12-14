//! Which joined rooms some users are in or banned from, as far as the store's
//! member lists know: for the Invites page (does the sender share a room with
//! us, are they banned from one) and the profile card (shared rooms, when the
//! server cannot tell).
//!
//! Only the member events are read, one store read per joined room for all
//! the users, several rooms at once. `Room::get_member_no_sync` reads five
//! things per user and room (member event, profile, power levels,
//! display-name ambiguity, ignored users), and both lookups walked every
//! joined room with it, one after the other.

use futures_util::StreamExt as _;
use matrix_sdk::Client;
use matrix_sdk::ruma::events::room::member::{MembershipState, RoomMemberEventContent};
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId, RoomId, UserId};
use matrix_sdk::store::StateStoreExt as _;

/// Store reads in flight at once. The SQLite store reads on a pool of
/// connections, so rooms read side by side finish several times sooner than
/// one after the other; more than this would only queue for the pool.
const PARALLEL_READS: usize = 8;

/// The membership of one user in one joined room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JoinedMembership {
    pub(crate) room_id: OwnedRoomId,
    pub(crate) user_id: OwnedUserId,
    pub(crate) membership: MembershipState,
}

/// The memberships of `users` in every joined room the store has a member
/// event of them for, in the order of the joined rooms. A room the store
/// fails to read is left out, as a member the store fails on was before.
pub(crate) async fn joined_memberships(
    client: &Client,
    users: &[OwnedUserId],
) -> Vec<JoinedMembership> {
    let mut out = Vec::new();
    if users.is_empty() {
        return out;
    }
    let store = client.state_store();
    let reads = client.joined_rooms().into_iter().map(|room| async move {
        let events = store
            .get_state_events_for_keys_static::<RoomMemberEventContent, _, _>(room.room_id(), users)
            .await
            .unwrap_or_default();
        (room, events)
    });
    let mut reads = futures_util::stream::iter(reads).buffered(PARALLEL_READS);
    while let Some((room, events)) = reads.next().await {
        let room_id = room.room_id();
        out.extend(events.into_iter().filter_map(|raw| {
            let event = raw.deserialize().ok()?;
            Some(JoinedMembership {
                room_id: room_id.to_owned(),
                user_id: event.user_id().to_owned(),
                membership: event.membership().clone(),
            })
        }));
    }
    out
}

/// Each user once, in the order first seen.
pub(crate) fn distinct_users<'a>(users: impl IntoIterator<Item = &'a UserId>) -> Vec<OwnedUserId> {
    let mut out: Vec<OwnedUserId> = Vec::new();
    for user in users {
        if !out.iter().any(|seen| seen == user) {
            out.push(user.to_owned());
        }
    }
    out
}

/// The rooms of `memberships` that `user` has joined, in order.
pub(crate) fn rooms_joined_by<'a>(
    memberships: &'a [JoinedMembership],
    user: &'a UserId,
) -> impl Iterator<Item = &'a RoomId> {
    memberships
        .iter()
        .filter(move |entry| entry.user_id == user && entry.membership == MembershipState::Join)
        .map(|entry| entry.room_id.as_ref())
}

#[cfg(test)]
mod tests {
    use matrix_sdk::ruma::{owned_room_id, owned_user_id, user_id};

    use super::*;

    fn entry(room: &str, user: &str, membership: MembershipState) -> JoinedMembership {
        JoinedMembership {
            room_id: RoomId::parse(room).unwrap(),
            user_id: UserId::parse(user).unwrap(),
            membership,
        }
    }

    #[test]
    fn distinct_users_keep_the_first_of_each() {
        let users = [
            user_id!("@b:x"),
            user_id!("@a:x"),
            user_id!("@b:x"),
            user_id!("@a:x"),
        ];
        assert_eq!(
            distinct_users(users),
            vec![owned_user_id!("@b:x"), owned_user_id!("@a:x")]
        );
    }

    #[test]
    fn only_joined_rooms_of_the_user_count() {
        let memberships = [
            entry("!one:x", "@a:x", MembershipState::Join),
            entry("!one:x", "@b:x", MembershipState::Join),
            entry("!two:x", "@a:x", MembershipState::Leave),
            entry("!three:x", "@a:x", MembershipState::Ban),
            entry("!four:x", "@a:x", MembershipState::Invite),
            entry("!five:x", "@a:x", MembershipState::Join),
        ];
        let rooms: Vec<OwnedRoomId> = rooms_joined_by(&memberships, user_id!("@a:x"))
            .map(ToOwned::to_owned)
            .collect();
        assert_eq!(
            rooms,
            vec![owned_room_id!("!one:x"), owned_room_id!("!five:x")]
        );
        assert_eq!(rooms_joined_by(&memberships, user_id!("@c:x")).count(), 0);
    }
}
