//! What is in a space, joined or not: the server's `/hierarchy`, one level and
//! one page at a time, through matrix-sdk-ui's `SpaceRoomList`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::anyhow;
use matrix_sdk::Client;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk_ui::spaces::room_list::SpaceRoomListPaginationState;
use matrix_sdk_ui::spaces::{SpaceRoom, SpaceRoomList};
use tracing::warn;

use crate::directory::one_line;
use crate::room_address::{RoomAddress, route_to};
use crate::service::{Core, CoreFuture};

/// A room or sub-space listed in a space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpaceChild {
    pub room_id: String,
    pub name: String,
    /// The main address, `#name:server`.
    pub alias: Option<String>,
    /// On one line; empty without one.
    pub topic: String,
    pub avatar_url: Option<String>,
    pub member_count: u64,
    pub is_space: bool,
    /// The admins of the space recommend it.
    pub suggested: bool,
    /// Joining takes an invite.
    pub invite_only: bool,
    /// What [`Core::join_room_at`] takes to join it.
    pub address: RoomAddress,
}

/// One page of the children of a space.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceChildren {
    /// The ones this page added, in the space's order.
    pub children: Vec<SpaceChild>,
    pub end_reached: bool,
}

struct Listing {
    list: SpaceRoomList,
    /// How many of the list's rooms have been handed out. Held while loading,
    /// so two calls cannot hand out the same ones.
    delivered: tokio::sync::Mutex<usize>,
}

/// The lists being paged through. Kept here rather than handed to the UI: they
/// hold the client, so signing out has to be able to drop them.
#[derive(Default)]
pub(crate) struct SpaceListings(Mutex<HashMap<OwnedRoomId, Arc<Listing>>>);

impl SpaceListings {
    pub(crate) fn clear(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<OwnedRoomId, Arc<Listing>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The list of `space_id`, a new one if there is none or `restart` is set.
    async fn get(&self, client: Client, space_id: OwnedRoomId, restart: bool) -> Arc<Listing> {
        if !restart && let Some(listing) = self.lock().get(&space_id) {
            return listing.clone();
        }
        let listing = Arc::new(Listing {
            list: SpaceRoomList::new(client, space_id.clone()).await,
            delivered: Default::default(),
        });
        self.lock().insert(space_id, listing.clone());
        listing
    }
}

fn space_child(room: &SpaceRoom) -> SpaceChild {
    let alias = room.canonical_alias.as_ref().map(ToString::to_string);
    let name = Some(one_line(room.name.as_deref()))
        .filter(|name| !name.is_empty())
        .or_else(|| alias.clone())
        .unwrap_or_else(|| room.display_name.clone());
    SpaceChild {
        room_id: room.room_id.to_string(),
        name,
        topic: one_line(room.topic.as_deref()),
        avatar_url: room.avatar_url.as_ref().map(ToString::to_string),
        member_count: room.num_joined_members,
        is_space: room.room_type == Some(RoomType::Space),
        suggested: room.suggested,
        // Restricted rooms are open to members of the space.
        invite_only: matches!(
            room.join_rule,
            Some(JoinRuleSummary::Invite | JoinRuleSummary::Knock | JoinRuleSummary::Private)
        ),
        address: route_to(&room.room_id, alias.as_deref(), &room.via),
        alias,
    }
}

fn hierarchy_error(kind: Option<&ErrorKind>, description: &str) -> String {
    match kind {
        Some(ErrorKind::Forbidden) => "You are not allowed to see what is in this space.".into(),
        Some(ErrorKind::LimitExceeded(_)) => {
            "The server asks you to slow down. Try again in a moment.".into()
        }
        _ => format!("Could not list the space: {description}"),
    }
}

impl Core {
    /// The next page of what is directly in `space_id`. With `restart` it
    /// starts again at the first page.
    pub fn load_space_children(
        &self,
        space_id: String,
        restart: bool,
    ) -> CoreFuture<SpaceChildren> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let space_id = RoomId::parse(&space_id)?;
            let listing = core.space_listings().get(client, space_id, restart).await;
            let mut delivered = listing.delivered.lock().await;
            listing.list.paginate().await.map_err(|err| {
                warn!("listing a space failed: {err:#}");
                anyhow!(hierarchy_error(
                    err.client_api_error_kind(),
                    &err.to_string()
                ))
            })?;
            let rooms = listing.list.rooms().await;
            let children = rooms.iter().skip(*delivered).map(space_child).collect();
            *delivered = rooms.len();
            Ok(SpaceChildren {
                children,
                end_reached: listing.list.pagination_state()
                    == SpaceRoomListPaginationState::Idle { end_reached: true },
            })
        })
    }

    /// Forgets how far the spaces were paged through, once nothing shows them.
    pub fn close_space_listings(&self) {
        self.space_listings().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::{owned_room_id, owned_server_name};

    fn room() -> SpaceRoom {
        SpaceRoom {
            room_id: owned_room_id!("!abc:origin.org"),
            canonical_alias: None,
            name: None,
            display_name: "Empty Room".into(),
            topic: None,
            avatar_url: None,
            room_type: None,
            num_joined_members: 4,
            join_rule: Some(JoinRuleSummary::Public),
            world_readable: None,
            guest_can_join: false,
            is_direct: None,
            children_count: 0,
            state: None,
            heroes: None,
            via: vec![owned_server_name!("via.org")],
            suggested: false,
            is_dm: None,
        }
    }

    #[test]
    fn children_are_converted() {
        let mut sdk = room();
        sdk.name = Some("General".into());
        sdk.topic = Some("Say\nhello".into());
        sdk.room_type = Some(RoomType::Space);
        sdk.suggested = true;
        let child = space_child(&sdk);
        assert_eq!(child.name, "General");
        assert_eq!(child.topic, "Say hello");
        assert_eq!(child.member_count, 4);
        assert!(child.is_space);
        assert!(child.suggested);
        assert!(!child.invite_only);
        assert_eq!(child.address.target, "!abc:origin.org");
        // The servers of the `m.space.child` event come first.
        assert_eq!(child.address.via, ["via.org", "origin.org"]);
    }

    #[test]
    fn unnamed_children_go_by_their_address() {
        let mut sdk = room();
        assert_eq!(space_child(&sdk).name, "Empty Room");
        sdk.canonical_alias = Some("#general:origin.org".try_into().unwrap());
        let child = space_child(&sdk);
        assert_eq!(child.name, "#general:origin.org");
        assert_eq!(child.address.target, "#general:origin.org");
    }

    #[test]
    fn invite_only_children_say_so() {
        let mut sdk = room();
        for (rule, invite_only) in [
            (Some(JoinRuleSummary::Invite), true),
            (Some(JoinRuleSummary::Knock), true),
            (Some(JoinRuleSummary::Private), true),
            (Some(JoinRuleSummary::Public), false),
            (None, false),
        ] {
            sdk.join_rule = rule;
            assert_eq!(space_child(&sdk).invite_only, invite_only);
        }
    }
}
