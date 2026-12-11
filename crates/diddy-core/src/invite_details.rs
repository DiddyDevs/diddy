//! What the Invites page of the inbox shows beyond [`InviteSummary`]: the
//! topic, the encryption badge, the reason and time of the invite, and the
//! facts its Primary / Public / Spam grouping is made of. Read on demand
//! (it walks the joined rooms for every sender), not with every room list
//! update.
//!
//! [`InviteSummary`]: crate::InviteSummary

use anyhow::Context as _;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::{OwnedUserId, RoomId};
use matrix_sdk::{Client, Room};

use crate::service::{Core, CoreFuture};

/// The details of one invite.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InviteDetails {
    pub room_id: String,
    /// On one line; empty without one.
    pub topic: String,
    pub is_encrypted: bool,
    /// What the sender wrote with the invite.
    pub reason: Option<String>,
    /// When the invite was sent, milliseconds since the epoch, if known.
    pub invited_at_ms: Option<u64>,
    /// The sender is in a room the user has joined too.
    pub shares_room: bool,
    /// The sender is banned from a room the user has joined.
    pub sender_banned: bool,
}

/// What the joined rooms say about one sender.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SenderFacts {
    shares_room: bool,
    banned: bool,
}

impl SenderFacts {
    fn add(&mut self, membership: &MembershipState) {
        match membership {
            MembershipState::Join => self.shares_room = true,
            MembershipState::Ban => self.banned = true,
            _ => {}
        }
    }
}

async fn sender_facts(client: &Client, sender: &OwnedUserId) -> SenderFacts {
    let mut facts = SenderFacts::default();
    for room in client.joined_rooms() {
        if let Ok(Some(member)) = room.get_member_no_sync(sender).await {
            facts.add(member.membership());
        }
        if facts.shares_room && facts.banned {
            break;
        }
    }
    facts
}

async fn details(client: &Client, room: &Room) -> InviteDetails {
    let invite = room.invite_details().await.ok();
    let own_event = invite.as_ref().map(|invite| invite.invitee.event().clone());
    let facts = match &invite {
        Some(invite) => sender_facts(client, &invite.inviter_id).await,
        None => SenderFacts::default(),
    };
    InviteDetails {
        room_id: room.room_id().to_string(),
        topic: crate::directory::one_line(room.topic().as_deref()),
        is_encrypted: room.encryption_state().is_encrypted(),
        reason: own_event
            .as_ref()
            .and_then(|event| event.reason())
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(str::to_owned),
        invited_at_ms: own_event
            .as_ref()
            .and_then(|event| event.origin_server_ts())
            .map(|ts| u64::from(ts.0)),
        shares_room: facts.shares_room,
        sender_banned: facts.banned,
    }
}

impl Core {
    /// The details of every pending invite, in no particular order.
    pub fn invite_details(&self) -> CoreFuture<Vec<InviteDetails>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let mut out = Vec::new();
            for room in client.invited_rooms() {
                out.push(details(&client, &room).await);
            }
            Ok(out)
        })
    }

    /// Reports a room to the server's administrators, e.g. a spam invite.
    pub fn report_room(&self, room_id: String, reason: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let id = RoomId::parse(&room_id).context("Not a room ID.")?;
            let room = client.get_room(&id).context("That room is not known.")?;
            room.report_room(reason)
                .await
                .context("Could not report the room.")?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sender_facts_collect_joins_and_bans() {
        let mut facts = SenderFacts::default();
        facts.add(&MembershipState::Leave);
        facts.add(&MembershipState::Invite);
        assert_eq!(facts, SenderFacts::default());
        facts.add(&MembershipState::Join);
        assert!(facts.shares_room && !facts.banned);
        facts.add(&MembershipState::Ban);
        assert!(facts.banned);
    }
}
