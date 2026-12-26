//! What is in a space, joined or not: the server's `/hierarchy`, one level and
//! one page at a time, through matrix-sdk-ui's `SpaceRoomList`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::anyhow;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::room::{JoinRuleSummary, RoomType};
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::{Client, HttpError};
use matrix_sdk_ui::spaces::room_list::SpaceRoomListPaginationState;
use matrix_sdk_ui::spaces::{SpaceRoom, SpaceRoomList};
use tracing::warn;

use crate::directory::one_line;
use crate::profile::is_options_room;
use crate::room_address::{RoomAddress, route_to};
use crate::service::{Core, CoreFuture};

/// How somebody who is not in a room of a space gets into it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChildEntry {
    /// It is open, at least to members of the space.
    #[default]
    Join,
    /// They may ask for an invite: [`Core::ask_to_join`].
    Ask,
    /// Somebody has to invite them.
    InviteOnly,
}

impl ChildEntry {
    fn from_rule(rule: Option<&JoinRuleSummary>) -> Self {
        match rule {
            Some(JoinRuleSummary::Knock) => Self::Ask,
            Some(JoinRuleSummary::Invite | JoinRuleSummary::Private) => Self::InviteOnly,
            // Restricted rooms are open to members of the space.
            _ => Self::Join,
        }
    }
}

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
    pub entry: ChildEntry,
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

/// The room list leaves out rooms that only carry profile data; so does the lobby.
fn is_shown(room: &SpaceRoom, show_options_rooms: bool) -> bool {
    show_options_rooms
        || room.room_type == Some(RoomType::Space)
        || !is_options_room(room.name.as_deref(), room.topic.as_deref())
}

fn space_child(room: &SpaceRoom) -> SpaceChild {
    let alias = room.canonical_alias.as_ref().map(ToString::to_string);
    let name = Some(one_line(room.name.as_deref()))
        .filter(|name| !name.is_empty())
        .or_else(|| alias.clone())
        .unwrap_or_else(|| crate::visible_text::clean(&room.display_name).into_owned());
    SpaceChild {
        room_id: room.room_id.to_string(),
        name,
        topic: one_line(room.topic.as_deref()),
        avatar_url: room.avatar_url.as_ref().map(ToString::to_string),
        member_count: room.num_joined_members,
        is_space: room.room_type == Some(RoomType::Space),
        suggested: room.suggested,
        entry: ChildEntry::from_rule(room.join_rule.as_ref()),
        address: route_to(&room.room_id, alias.as_deref(), &room.via),
        alias,
    }
}

/// Why a page of a space could not be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Failure {
    Forbidden,
    RateLimited,
    /// No answer within the SDK's 30 seconds. A homeserver lists a space it is
    /// not in over federation, which for a large one can take longer than that
    /// the first time.
    TimedOut,
    /// No connection to the homeserver.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    Unreachable,
    Other(String),
}

impl Failure {
    fn of(err: &matrix_sdk::Error) -> Self {
        match err.client_api_error_kind() {
            Some(ErrorKind::Forbidden) => return Self::Forbidden,
            Some(ErrorKind::LimitExceeded(_)) => return Self::RateLimited,
            _ => {}
        }
        let network = match err {
            matrix_sdk::Error::Http(http) => match http.as_ref() {
                HttpError::Reqwest(network) => Some(network),
                _ => None,
            },
            _ => None,
        };
        match network {
            Some(network) if network.is_timeout() => Self::TimedOut,
            #[cfg(not(target_family = "wasm"))]
            Some(network) if network.is_connect() => Self::Unreachable,
            _ => Self::Other(err.to_string()),
        }
    }

    /// What the lobby shows. The SDK's own text for a network failure is the
    /// full request URL and nothing about the cause.
    fn message(&self) -> String {
        match self {
            Self::Forbidden => {
                diddy_i18n::t!("You are not allowed to see what is in this space.").into()
            }
            Self::RateLimited => {
                diddy_i18n::t!("The server asks you to slow down. Try again in a moment.").into()
            }
            Self::TimedOut => diddy_i18n::t!(
                "Your server is taking too long to list this space. Large spaces can take a \
                 while the first time; try again in a moment."
            )
            .into(),
            Self::Unreachable => {
                diddy_i18n::t!("Could not reach your server. Check your connection and try again.")
                    .into()
            }
            Self::Other(description) => {
                diddy_i18n::t!("Could not list the space: {{reason}}", reason = description)
            }
        }
    }
}

/// Attempts at one page before the lobby shows the error. The SDK does not
/// repeat a request that failed on the network.
const ATTEMPTS: u32 = 3;

/// How long to wait before attempt `attempt + 1` after `failure`, or `None`
/// to give up. A server that timed out may still be fetching the space over
/// federation, so a later attempt often gets the answer sooner.
fn retry_delay(attempt: u32, failure: &Failure) -> Option<Duration> {
    let transient = matches!(failure, Failure::TimedOut | Failure::Unreachable);
    (transient && attempt < ATTEMPTS).then(|| Duration::from_secs(u64::from(attempt)))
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
            let mut attempt = 1;
            while let Err(err) = listing.list.paginate().await {
                let failure = Failure::of(&err);
                warn!("listing a space failed (attempt {attempt}): {err:#} ({failure:?})");
                let Some(delay) = retry_delay(attempt, &failure) else {
                    return Err(anyhow!(failure.message()));
                };
                crate::tasks::time::sleep(delay).await;
                attempt += 1;
            }
            let rooms = listing.list.rooms().await;
            let show_options_rooms = core.show_options_rooms();
            let children = rooms
                .iter()
                .skip(*delivered)
                .filter(|room| is_shown(room, show_options_rooms))
                .map(space_child)
                .collect();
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
        assert_eq!(child.entry, ChildEntry::Join);
        assert_eq!(child.address.target, "!abc:origin.org");
        // The servers of the `m.space.child` event come first.
        assert_eq!(child.address.via, ["via.org", "origin.org"]);
    }

    #[test]
    fn options_rooms_are_not_listed() {
        let mut by_name = room();
        by_name.name = Some("Diddy Options".into());
        let mut by_topic = room();
        by_topic.name = Some("Profiles".into());
        by_topic.topic = Some("Please do not delete. [diddy-options]".into());
        for options in [&by_name, &by_topic] {
            assert!(!is_shown(options, false));
            assert!(is_shown(options, true));
        }
        assert!(is_shown(&room(), false));
        // The room list never leaves out a space.
        by_name.room_type = Some(RoomType::Space);
        assert!(is_shown(&by_name, false));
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
    fn network_failures_are_tried_again() {
        for failure in [Failure::TimedOut, Failure::Unreachable] {
            assert_eq!(retry_delay(1, &failure), Some(Duration::from_secs(1)));
            assert_eq!(retry_delay(2, &failure), Some(Duration::from_secs(2)));
            assert_eq!(retry_delay(ATTEMPTS, &failure), None);
        }
    }

    #[test]
    fn answers_from_the_server_are_final() {
        for failure in [
            Failure::Forbidden,
            Failure::RateLimited,
            Failure::Other("M_UNKNOWN".into()),
        ] {
            assert_eq!(retry_delay(1, &failure), None);
        }
    }

    #[test]
    fn network_failures_do_not_show_the_url() {
        for failure in [Failure::TimedOut, Failure::Unreachable] {
            let message = failure.message();
            assert!(!message.contains("http"), "{message}");
            assert!(message.contains("try again"), "{message}");
        }
        assert_eq!(
            Failure::Other("boom".into()).message(),
            "Could not list the space: boom"
        );
    }

    #[test]
    fn children_say_how_to_get_in() {
        let mut sdk = room();
        for (rule, entry) in [
            (Some(JoinRuleSummary::Invite), ChildEntry::InviteOnly),
            (Some(JoinRuleSummary::Knock), ChildEntry::Ask),
            (Some(JoinRuleSummary::Private), ChildEntry::InviteOnly),
            (Some(JoinRuleSummary::Public), ChildEntry::Join),
            (None, ChildEntry::Join),
        ] {
            sdk.join_rule = rule;
            assert_eq!(space_child(&sdk).entry, entry);
        }
    }
}
