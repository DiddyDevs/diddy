//! What the Invites page of the inbox shows beyond [`InviteSummary`]: the
//! topic, the encryption badge, the reason and time of the invite, and the
//! facts its Primary / Public / Spam grouping is made of. Read on demand
//! (it reads the member events of the senders in every joined room), not
//! with every room list update.
//!
//! [`InviteSummary`]: crate::InviteSummary

use diddy_i18n::t;
use std::collections::HashMap;

use anyhow::Context as _;
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::{OwnedUserId, RoomId, UserId};
use matrix_sdk::{Client, Room};

use crate::service::{Core, CoreFuture};
use crate::shared_rooms::{JoinedMembership, joined_memberships};
use crate::timeline::distinct_users;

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

/// What the joined rooms say about each sender in `memberships`.
fn sender_facts(memberships: &[JoinedMembership]) -> HashMap<&UserId, SenderFacts> {
    let mut facts: HashMap<&UserId, SenderFacts> = HashMap::new();
    for entry in memberships {
        facts
            .entry(entry.user_id.as_ref())
            .or_default()
            .add(&entry.membership);
    }
    facts
}

/// An invite as the SDK describes it, before the joined rooms are asked
/// about its sender.
struct Invite {
    room: Room,
    details: Option<matrix_sdk::room::Invite>,
}

fn details(invite: &Invite, facts: SenderFacts) -> InviteDetails {
    let room = &invite.room;
    let own_event = invite
        .details
        .as_ref()
        .map(|invite| invite.invitee.event().clone());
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

/// The details of every pending invite. The joined rooms are read once for
/// all senders.
async fn invite_details(client: &Client) -> Vec<InviteDetails> {
    let mut invites = Vec::new();
    for room in client.invited_rooms() {
        let details = room.invite_details().await.ok();
        invites.push(Invite { room, details });
    }
    let senders: Vec<OwnedUserId> = distinct_users(
        invites
            .iter()
            .filter_map(|invite| Some(&*invite.details.as_ref()?.inviter_id)),
    );
    let memberships = joined_memberships(client, &senders).await;
    let facts = sender_facts(&memberships);
    invites
        .iter()
        .map(|invite| {
            let facts = invite
                .details
                .as_ref()
                .and_then(|details| facts.get(&*details.inviter_id))
                .copied()
                .unwrap_or_default();
            details(invite, facts)
        })
        .collect()
}

impl Core {
    /// The details of every pending invite, in no particular order.
    pub fn invite_details(&self) -> CoreFuture<Vec<InviteDetails>> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            Ok(invite_details(&client).await)
        })
    }

    /// Reports a room to the server's administrators, e.g. a spam invite.
    pub fn report_room(&self, room_id: String, reason: String) -> CoreFuture<()> {
        let core = self.clone();
        self.run(async move {
            let client = core.client().await?;
            let id = RoomId::parse(&room_id).context(t!("Not a room ID."))?;
            let room = client
                .get_room(&id)
                .context(diddy_i18n::t!("That room is not known."))?;
            room.report_room(reason)
                .await
                .map_err(crate::tasks::error)
                .context(diddy_i18n::t!("Could not report the room."))?;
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

    #[test]
    fn sender_facts_are_kept_per_sender() {
        let entry = |room: &str, user: &str, membership| JoinedMembership {
            room_id: RoomId::parse(room).unwrap(),
            user_id: UserId::parse(user).unwrap(),
            membership,
        };
        let memberships = [
            entry("!one:x", "@friend:x", MembershipState::Join),
            entry("!one:x", "@spammer:x", MembershipState::Leave),
            entry("!two:x", "@spammer:x", MembershipState::Ban),
            entry("!two:x", "@friend:x", MembershipState::Leave),
        ];
        let facts = sender_facts(&memberships);
        assert_eq!(
            facts[matrix_sdk::ruma::user_id!("@friend:x")],
            SenderFacts {
                shares_room: true,
                banned: false
            }
        );
        assert_eq!(
            facts[matrix_sdk::ruma::user_id!("@spammer:x")],
            SenderFacts {
                shares_room: false,
                banned: true
            }
        );
        assert!(!facts.contains_key(matrix_sdk::ruma::user_id!("@stranger:x")));
    }
}
