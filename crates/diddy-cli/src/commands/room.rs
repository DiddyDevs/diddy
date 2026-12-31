//! Rooms, spaces and invites.

use diddy_core::automation::PostPage;
use diddy_core::create_options::RoomAccess;
use diddy_core::{Core, NewRoom, RoomSummary};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Nothing, OneRoom, yes};
use crate::command::{Context, find_room, room_id};
use crate::failure::{Code, Failure, Outcome};

pub(super) fn summary(room: &RoomSummary) -> Value {
    let mut shown = json!({
        "id": room.id,
        "name": room.title(),
        "direct": room.is_direct,
        "unread": room.unread_notifications,
        "mentions": room.unread_highlights,
        "encrypted": room.is_encrypted,
    });
    if let Some(alias) = &room.alias {
        shown["address"] = json!(alias);
    }
    if let Some(user) = &room.dm_user_id {
        shown["with"] = json!(user);
    }
    if let Some(latest) = &room.latest {
        shown["last_message_at_ms"] = json!(latest.at_ms);
    }
    shown
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// Only rooms with this in their name
    pub search: Option<String>,
    /// Only rooms with unread messages
    #[serde(default)]
    pub unread: bool,
    /// Only direct chats
    #[serde(default)]
    pub direct: bool,
    /// Only the rooms of this space (ID or name)
    pub space: Option<String>,
    /// At most this many (default 50)
    pub limit: Option<usize>,
}

pub async fn list(context: Context, input: List) -> Outcome {
    let core = context.core().await?;
    let space = input
        .space
        .as_deref()
        .map(|space| find_space(&core, space))
        .transpose()?;
    let search = input.search.unwrap_or_default().to_lowercase();
    let mut rooms = core.rooms();
    rooms.retain(|room| {
        room.is_listed()
            && (!input.unread || room.unread_notifications > 0)
            && (!input.direct || room.is_direct)
            && room.title().to_lowercase().contains(&search)
            && space
                .as_ref()
                .is_none_or(|space| room.parent_space_ids.contains(space))
    });
    rooms.sort_by_key(|room| std::cmp::Reverse(room.recency));
    let total = rooms.len();
    rooms.truncate(input.limit.unwrap_or(50));
    let shown: Vec<_> = rooms.iter().map(summary).collect();
    Ok(json!({ "rooms": shown, "total": total }))
}

fn find_space(core: &Core, query: &str) -> Outcome<String> {
    let name = query.to_lowercase();
    core.spaces()
        .into_iter()
        .find(|space| space.id == query || space.name.to_lowercase() == name)
        .map(|space| space.id)
        .ok_or_else(|| Failure::new(Code::NotFound, format!("No joined space {query}.")))
}

pub async fn info(context: Context, input: OneRoom) -> Outcome {
    let core = context.core().await?;
    let rooms = core.rooms();
    let room = find_room(&rooms, &input.room)?;
    let mut shown = summary(room);
    shown["topic"] = json!(room.topic);
    shown["members"] = json!(room.member_count);
    shown["public"] = json!(room.is_public);
    shown["voice"] = json!(room.is_call_room);
    shown["spaces"] = json!(room.parent_space_ids);
    Ok(shown)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Members {
    /// The room: its ID, address or exact name, or the Matrix ID of the other person in a direct chat
    pub room: String,
    /// Only people with this in their name or Matrix ID
    pub search: Option<String>,
    /// At most this many (default 100)
    pub limit: Option<usize>,
}

pub async fn members(context: Context, input: Members) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    let mut members = core.room_members(room).await?.members;
    let search = input.search.unwrap_or_default().to_lowercase();
    members.retain(|member| {
        member.name().to_lowercase().contains(&search)
            || member.user_id.to_lowercase().contains(&search)
    });
    members.sort_by_key(|member| {
        (
            std::cmp::Reverse(member.power_level),
            member.user_id.clone(),
        )
    });
    let total = members.len();
    members.truncate(input.limit.unwrap_or(100));
    let shown: Vec<_> = members
        .iter()
        .map(|member| {
            json!({
                "user_id": member.user_id,
                "name": member.name(),
                "membership": format!("{:?}", member.membership).to_lowercase(),
                "role": format!("{:?}", member.role()).to_lowercase(),
                "bot": member.bot,
            })
        })
        .collect();
    Ok(json!({ "members": shown, "total": total }))
}

pub async fn read(context: Context, input: OneRoom) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    core.mark_room_read(room).await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The name of the room
    pub name: String,
    /// What it is about
    pub topic: Option<String>,
    /// Anybody can join; such a room is not encrypted
    #[serde(default)]
    pub public: bool,
    /// The local part of the address of a public room: `lounge` for #lounge:server
    pub address: Option<String>,
    /// End-to-end encryption of a room that is not public; it cannot be switched off later
    #[serde(default = "yes")]
    pub encrypted: bool,
    /// The space to put it in (ID or name)
    pub space: Option<String>,
    /// Matrix IDs of people to invite
    #[serde(default)]
    pub invite: Vec<String>,
}

pub async fn create(context: Context, input: Create) -> Outcome {
    let core = context.core().await?;
    let space_id = input
        .space
        .as_deref()
        .map(|space| find_space(&core, space))
        .transpose()?;
    let created = core
        .create_room(NewRoom {
            name: input.name,
            topic: input.topic.unwrap_or_default(),
            access: if input.public {
                RoomAccess::Public
            } else {
                RoomAccess::Private
            },
            alias: input.address.unwrap_or_default(),
            encrypted: input.encrypted && !input.public,
            space_id,
            voice: false,
            options: Default::default(),
        })
        .await?;
    // The room is there now, so what fails from here on is told next to its ID.
    let mut problems: Vec<String> = created.space_error.into_iter().collect();
    for user in input.invite {
        if let Err(err) = core.invite_user(created.room_id.clone(), user).await {
            problems.push(format!("{err:#}"));
        }
    }
    Ok(json!({ "id": created.room_id, "problems": problems }))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Join {
    /// The address, ID or matrix.to link of the room
    pub address: String,
}

pub async fn join(context: Context, input: Join) -> Outcome {
    let core = context.core().await?;
    let id = core.join_room(input.address).await?;
    Ok(json!({ "id": id }))
}

pub async fn leave(context: Context, input: OneRoom) -> Outcome {
    let (core, room) = context.room(&input.room).await?;
    core.leave_room(room).await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Invite {
    /// The room: its ID, address or exact name
    pub room: String,
    /// The Matrix IDs of the people
    pub users: Vec<String>,
    /// Why, for the invited to read
    pub reason: Option<String>,
}

pub async fn invite(context: Context, input: Invite) -> Outcome {
    super::people::moderate(
        context,
        diddy_core::moderation::ModerationAction::Invite,
        input.room,
        input.users,
        input.reason,
    )
    .await
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Search {
    /// What to look for; empty lists the largest rooms
    #[serde(default)]
    pub text: String,
    /// Another server's list, e.g. `matrix.org`
    pub server: Option<String>,
    /// `next` of the page before
    pub from: Option<String>,
}

pub async fn search(context: Context, input: Search) -> Outcome {
    let core = context.core().await?;
    let query = diddy_core::directory::DirectoryQuery {
        server: input.server.unwrap_or_default(),
        term: input.text,
        since: input.from,
        ..Default::default()
    };
    let page = core.public_rooms(query).await?;
    let rooms: Vec<_> = page
        .rooms
        .iter()
        .map(|room| {
            json!({
                "id": room.room_id,
                "name": room.name,
                "address": room.alias,
                "topic": room.topic,
                "members": room.member_count,
                "space": room.is_space,
            })
        })
        .collect();
    Ok(json!({ "rooms": rooms, "next": page.next }))
}

pub async fn spaces(context: Context, _: Nothing) -> Outcome {
    let core = context.core().await?;
    let spaces: Vec<_> = core
        .spaces()
        .iter()
        .map(|space| {
            json!({
                "id": space.id,
                "name": space.name,
                "topic": space.topic,
                "rooms": space.children,
            })
        })
        .collect();
    Ok(spaces.into())
}

pub async fn invites(context: Context, _: Nothing) -> Outcome {
    let core = context.core().await?;
    let invites: Vec<_> = core
        .invites()
        .iter()
        .map(|invite| {
            json!({
                "id": invite.room_id,
                "name": invite.name,
                "from": invite.inviter_id,
                "from_name": invite.inviter_name,
            })
        })
        .collect();
    Ok(invites.into())
}

/// The room of an invite, which is not among the joined ones.
async fn invited(context: &Context, room: &str) -> Outcome<(Core, String)> {
    let core = context.core().await?;
    let invites = core.invites();
    let found = invites
        .iter()
        .find(|invite| invite.room_id == room || invite.name.eq_ignore_ascii_case(room));
    match found {
        Some(invite) => {
            let id = invite.room_id.clone();
            Ok((core, id))
        }
        None => Err(Failure::new(
            Code::NotFound,
            format!("No invite to {room}. See `invite list`."),
        )),
    }
}

pub async fn accept(context: Context, input: OneRoom) -> Outcome {
    // Accepted before: then the room is a joined one.
    let (core, room) = match invited(&context, &input.room).await {
        Err(failure) if failure.code == Code::NotFound => {
            let core = context.core().await?;
            let id = room_id(&core, &input.room).map_err(|_| failure)?;
            return Ok(json!({ "id": id }));
        }
        found => found?,
    };
    core.accept_invite(room.clone()).await?;
    Ok(json!({ "id": room }))
}

pub async fn decline(context: Context, input: OneRoom) -> Outcome {
    let (core, room) = invited(&context, &input.room).await?;
    core.decline_invite(room, false).await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Person {
    /// The Matrix ID of the person
    pub user: String,
}

pub async fn dm(context: Context, input: Person) -> Outcome {
    let core = context.core().await?;
    let id = core.start_dm(input.user).await?;
    Ok(json!({ "id": id }))
}

/// Not to be confused with [`read`]: the messages themselves.
pub(super) fn page(page: PostPage) -> Outcome {
    serde_json::to_value(page).map_err(|err| Failure::from(anyhow::Error::new(err)))
}
