//! Plain data and rules for invites, joining, leaving, creating rooms and
//! member lists. The commands that use them are in `service/membership.rs`.

use crate::create_options::{CreateOptions, RoomAccess};
use diddy_i18n::{t, tc};
use std::collections::BTreeMap;

use matrix_sdk::ruma::api::error::{ErrorKind, RetryAfter};
use matrix_sdk::ruma::events::room::member::MembershipState;
use matrix_sdk::ruma::room::{JoinRule, JoinRuleSummary};
use serde::{Deserialize, Serialize};
use web_time::{Duration, SystemTime};

use crate::senders::PowerTag;

/// Power level from which a member counts as an administrator.
pub const ADMIN_POWER: i64 = 100;
/// Power level from which a member counts as a moderator.
pub const MODERATOR_POWER: i64 = 50;
/// Stands for the unlimited power of a room creator (room version 12 on).
pub const CREATOR_POWER: i64 = i64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InviteKind {
    DirectMessage,
    Room,
    Space,
}

/// A room or space the user is invited to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InviteSummary {
    pub room_id: String,
    /// For direct chats, usually the inviter's name.
    pub name: String,
    /// MXC URI of the room's avatar, or of the inviter's for a direct chat.
    pub avatar_url: Option<String>,
    pub kind: InviteKind,
    pub inviter_id: Option<String>,
    /// Their profile name, if the invite came with it.
    pub inviter_name: Option<String>,
}

/// A room the user left or was removed from, until they forget it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftRoomSummary {
    pub room_id: String,
    pub name: String,
    pub avatar_url: Option<String>,
    pub banned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberRole {
    Member,
    Moderator,
    Admin,
}

impl MemberRole {
    pub fn from_power_level(level: i64) -> Self {
        if level >= ADMIN_POWER {
            Self::Admin
        } else if level >= MODERATOR_POWER {
            Self::Moderator
        } else {
            Self::Member
        }
    }

    /// The badge in the member list; ordinary members have none.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Admin => Some("Admin"),
            Self::Moderator => Some("Moderator"),
            Self::Member => None,
        }
    }
}

/// Where somebody stands in a room, as the member list filters it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Membership {
    Joined,
    Invited,
    /// Asked to join, and nobody has answered yet.
    Knocked,
    /// Left on their own.
    Left,
    /// Removed by somebody else.
    Kicked,
    Banned,
}

impl Membership {
    /// The member list's filter menu, in order.
    pub const ALL: [Self; 6] = [
        Self::Joined,
        Self::Invited,
        Self::Knocked,
        Self::Left,
        Self::Kicked,
        Self::Banned,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Joined => tc!("membership", "Joined"),
            Self::Invited => tc!("membership", "Invited"),
            Self::Knocked => tc!("membership", "Asked to Join"),
            Self::Left => tc!("membership", "Left"),
            Self::Kicked => tc!("membership", "Kicked"),
            Self::Banned => tc!("membership", "Banned"),
        }
    }

    /// From a member event: a leave sent by somebody else than the member is
    /// a kick. `None` for a membership this version does not know.
    pub fn from_event(state: &MembershipState, sender: &str, member: &str) -> Option<Self> {
        match state {
            MembershipState::Join => Some(Self::Joined),
            MembershipState::Invite => Some(Self::Invited),
            MembershipState::Knock => Some(Self::Knocked),
            MembershipState::Leave if sender == member => Some(Self::Left),
            MembershipState::Leave => Some(Self::Kicked),
            MembershipState::Ban => Some(Self::Banned),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberSort {
    ZToA,
    /// Latest membership change first.
    Newest,
    Oldest,
    /// Last, because `serde(other)` must be; unknown values map here.
    #[default]
    #[serde(other)]
    AToZ,
}

impl MemberSort {
    /// The sort menu, in order.
    pub const ALL: [Self; 4] = [Self::AToZ, Self::ZToA, Self::Newest, Self::Oldest];

    pub fn label(self) -> &'static str {
        match self {
            Self::AToZ => t!("A to Z"),
            Self::ZToA => t!("Z to A"),
            Self::Newest => t!("Newest"),
            Self::Oldest => t!("Oldest"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberSummary {
    pub user_id: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    /// [`CREATOR_POWER`] for room creators with unlimited power.
    pub power_level: i64,
    pub membership: Membership,
    /// When the membership last changed, in milliseconds since the Unix
    /// epoch; unknown for invites seen from outside the room.
    pub since: Option<u64>,
    /// Announced itself as a bot in this room
    /// ([`crate::senders::BOT_EVENT`]).
    pub bot: bool,
}

/// The name a member is shown with: the profile name, or the local part of the ID without one.
pub(crate) fn shown_name<'a>(display_name: Option<&'a str>, user_id: &'a str) -> &'a str {
    match display_name {
        Some(name) if !name.trim().is_empty() => name,
        _ => user_id
            .trim_start_matches('@')
            .split(':')
            .next()
            .unwrap_or(user_id),
    }
}

impl MemberSummary {
    /// The profile name, or the local part of the ID without one.
    pub fn name(&self) -> &str {
        shown_name(self.display_name.as_deref(), &self.user_id)
    }

    pub fn role(&self) -> MemberRole {
        MemberRole::from_power_level(self.power_level)
    }
}

/// The members of a room, in no particular order: the joined and invited
/// ones, and for the member panel also those who left or were banned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoomMembers {
    pub members: Vec<MemberSummary>,
    /// Whether the user may invite others.
    pub can_invite: bool,
    /// The server could not be asked, so only the locally known members are
    /// listed.
    pub incomplete: bool,
    /// The room's own names for power levels
    /// ([`crate::senders::POWER_LEVEL_TAGS_EVENT`]).
    pub power_tags: BTreeMap<i64, PowerTag>,
}

/// How somebody who is not in a room can get in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinAccess {
    Public,
    /// Members of certain spaces may join without an invite.
    Restricted,
    /// People may ask to be invited.
    Knock,
    InviteOnly,
}

impl JoinAccess {
    pub(crate) fn from_join_rule(rule: Option<&JoinRule>) -> Self {
        match rule {
            Some(JoinRule::Public) => Self::Public,
            Some(JoinRule::Restricted(_)) => Self::Restricted,
            Some(JoinRule::Knock | JoinRule::KnockRestricted(_)) => Self::Knock,
            // Also for a missing or unknown rule: warning once too often is
            // the harmless mistake.
            _ => Self::InviteOnly,
        }
    }

    pub(crate) fn from_summary(rule: &JoinRuleSummary) -> Self {
        match rule {
            JoinRuleSummary::Public => Self::Public,
            JoinRuleSummary::Restricted(_) => Self::Restricted,
            JoinRuleSummary::Knock | JoinRuleSummary::KnockRestricted(_) => Self::Knock,
            _ => Self::InviteOnly,
        }
    }
}

/// Someone else who is in the room, or invited to it.
#[derive(Clone, Copy, Debug)]
pub struct OtherMember {
    pub power_level: i64,
    pub invited: bool,
}

/// What decides whether leaving a room can be undone.
#[derive(Clone, Debug)]
pub struct LeaveFacts {
    pub access: JoinAccess,
    pub own_power_level: i64,
    /// Power level needed to invite people.
    pub invite_level: i64,
    pub others: Vec<OtherMember>,
}

/// What the user should know before leaving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaveWarning {
    /// Nobody else has joined, so the room is lost.
    LastMember,
    /// Nobody who stays is allowed to invite, so nobody can get in again.
    NobodyCanInvite,
    /// The only admin of a room that needs an invite.
    LastAdminInviteOnly,
    /// The only admin of a room one can come back to.
    LastAdmin,
    /// Coming back takes a new invite.
    InviteOnly,
}

impl LeaveWarning {
    pub fn message(self) -> &'static str {
        match self {
            Self::LastMember => t!(
                "You are the last person here. Once you leave, nobody may be able to join this room again, including you."
            ),
            Self::NobodyCanInvite => t!(
                "Nobody who stays is allowed to invite people, so you will not be able to come back."
            ),
            Self::LastAdminInviteOnly => t!(
                "You are the only admin of this invite-only room. Nobody will be able to manage it, and you need a new invite to come back."
            ),
            Self::LastAdmin => t!(
                "You are the only admin. Nobody will be able to manage this room after you leave."
            ),
            Self::InviteOnly => t!("This room is invite-only. You need a new invite to come back."),
        }
    }

    /// [`message`](Self::message) for leaving a space.
    pub fn space_message(self) -> &'static str {
        match self {
            Self::LastMember => t!(
                "You are the last person here. Once you leave, nobody may be able to join this space again, including you."
            ),
            Self::NobodyCanInvite => self.message(),
            Self::LastAdminInviteOnly => t!(
                "You are the only admin of this invite-only space. Nobody will be able to manage it, and you need a new invite to come back."
            ),
            Self::LastAdmin => t!(
                "You are the only admin. Nobody will be able to manage this space after you leave."
            ),
            Self::InviteOnly => {
                t!("This space is invite-only. You need a new invite to come back.")
            }
        }
    }

    /// Whether leaving is likely irreversible.
    pub fn is_severe(self) -> bool {
        !matches!(self, Self::InviteOnly)
    }
}

pub fn leave_warning(facts: &LeaveFacts) -> Option<LeaveWarning> {
    let joined = || facts.others.iter().filter(|member| !member.invited);
    if joined().next().is_none() {
        return Some(LeaveWarning::LastMember);
    }
    let last_admin = facts.own_power_level >= ADMIN_POWER
        && !joined().any(|member| member.power_level >= ADMIN_POWER);
    let needs_invite = matches!(facts.access, JoinAccess::InviteOnly | JoinAccess::Knock);
    // Restricted rooms also need somebody inside who may invite, to vouch for
    // a join.
    if facts.access != JoinAccess::Public
        && !joined().any(|member| member.power_level >= facts.invite_level)
    {
        return Some(LeaveWarning::NobodyCanInvite);
    }
    match (last_admin, needs_invite) {
        (true, true) => Some(LeaveWarning::LastAdminInviteOnly),
        (true, false) => Some(LeaveWarning::LastAdmin),
        (false, true) => Some(LeaveWarning::InviteOnly),
        (false, false) => None,
    }
}

/// Joining was refused, but the room lets people ask for an invite:
/// [`Core::ask_to_join`](crate::Core::ask_to_join). The UI finds it with
/// `downcast_ref` on the error of a join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AskFirst {
    /// The user has asked already and waits for an answer.
    pub asked: bool,
}

impl std::fmt::Display for AskFirst {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.asked {
            t!("You have asked to join this room. You get an invite once somebody lets you in.")
        } else {
            t!("This room is invite-only, but you can ask to join it.")
        })
    }
}

impl std::error::Error for AskFirst {}

/// Why the server did not let us join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum JoinRefusal {
    NotFound,
    Forbidden,
    /// The server knows nobody who could let us in.
    NoKnownServers,
    /// The homeserver got no answer from the server that has the room.
    ServerGone,
    RateLimited,
    UnsupportedVersion,
    /// A restricted room whose condition we do not meet.
    NotInAllowedSpace,
    Other(String),
}

impl JoinRefusal {
    pub(crate) fn of(err: &matrix_sdk::Error) -> Self {
        let status = err
            .as_client_api_error()
            .map(|error| error.status_code.as_u16());
        Self::classify(err.client_api_error_kind(), status, &err.to_string())
    }

    pub(crate) fn classify(
        kind: Option<&ErrorKind>,
        status: Option<u16>,
        description: &str,
    ) -> Self {
        // Synapse reports this as `M_UNKNOWN` or `M_NOT_FOUND`.
        if description
            .to_ascii_lowercase()
            .contains("no known servers")
        {
            return Self::NoKnownServers;
        }
        if matches!(status, Some(502 | 504)) {
            return Self::ServerGone;
        }
        match kind {
            Some(ErrorKind::NotFound) => Self::NotFound,
            Some(ErrorKind::Forbidden) => Self::Forbidden,
            Some(ErrorKind::LimitExceeded(_)) => Self::RateLimited,
            Some(ErrorKind::IncompatibleRoomVersion(_) | ErrorKind::UnsupportedRoomVersion) => {
                Self::UnsupportedVersion
            }
            Some(ErrorKind::UnableToAuthorizeJoin | ErrorKind::UnableToGrantJoin) => {
                Self::NotInAllowedSpace
            }
            _ => Self::Other(description.to_owned()),
        }
    }

    /// Whether the room's join rule may be why, so it is worth asking for.
    pub(crate) fn may_be_the_rule(&self) -> bool {
        matches!(self, Self::Forbidden | Self::NotInAllowedSpace)
    }

    /// Whether asking to join is the way in.
    pub(crate) fn may_ask(&self, access: Option<JoinAccess>) -> bool {
        self.may_be_the_rule() && access == Some(JoinAccess::Knock)
    }

    /// `access` is the room's join rule, when the server would tell.
    pub(crate) fn message(&self, access: Option<JoinAccess>) -> String {
        match self {
            Self::NotFound => t!("No room was found at that address.").into(),
            Self::Forbidden => match access {
                Some(JoinAccess::InviteOnly) => {
                    t!("This room is invite-only. Ask a member to invite you.").into()
                }
                Some(JoinAccess::Knock) => AskFirst { asked: false }.to_string(),
                Some(JoinAccess::Restricted) => Self::NotInAllowedSpace.message(access),
                Some(JoinAccess::Public) => t!("You are not allowed to join this room. You may have been banned from it.").into(),
                None => t!("You are not allowed to join this room. It may be invite-only, or you may have been banned.").into(),
            },
            Self::NoKnownServers => t!("No server could be found that knows this room. Use a matrix.to link that includes `via` servers.").into(),
            Self::ServerGone => t!("The server of this room does not answer. Check the address, or try again later.").into(),
            Self::RateLimited => t!("The server asks you to slow down. Try again in a moment.").into(),
            Self::UnsupportedVersion => {
                t!("Your homeserver does not support this room's version.").into()
            }
            Self::NotInAllowedSpace => t!("Only members of certain spaces can join this room. Join the space first, or ask for an invite.").into(),
            Self::Other(description) => t!("Could not join the room: {{reason}}", reason = description),
        }
    }
}

/// What the "create room" dialog collects.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NewRoom {
    pub name: String,
    /// Empty for none.
    pub topic: String,
    pub access: RoomAccess,
    /// The wanted address of a public room, as typed; empty for none.
    pub alias: String,
    /// End-to-end encryption; not for public rooms.
    pub encrypted: bool,
    /// The space to list the room in, which restricted access names too.
    pub space_id: Option<String>,
    /// A room made for calls, shown with a speaker.
    pub voice: bool,
    pub options: CreateOptions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedRoom {
    pub room_id: String,
    /// The room exists but could not be added to the space.
    pub space_error: Option<String>,
}

/// The local part of a new room's address. Accepts `name`, `#name` and
/// `#name:server` with the user's own server, because a server only hands out
/// its own addresses.
pub fn alias_local_part(input: &str, own_server: &str) -> Result<String, String> {
    let input = input.trim();
    let input = input.strip_prefix('#').unwrap_or(input);
    let local = match input.split_once(':') {
        Some((local, server)) if server == own_server => local,
        Some(_) => {
            return Err(t!(
                "The address has to be on {{server}}.",
                server = own_server
            ));
        }
        None => input,
    };
    if local.is_empty() {
        return Err(t!("A public room needs an address.").into());
    }
    if local
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '#')
    {
        return Err(t!("The address cannot contain spaces or #.").into());
    }
    // The whole alias, with `#` and `:`, is limited to 255 bytes.
    if local.len() + own_server.len() + 2 > 255 {
        return Err(t!("The address is too long.").into());
    }
    Ok(local.to_owned())
}

/// How long the server asks to wait, if it says that it had too many requests;
/// the inner `None` if it does not say how long.
pub(crate) fn rate_limit(kind: Option<&ErrorKind>) -> Option<Option<Duration>> {
    let Some(ErrorKind::LimitExceeded(data)) = kind else {
        return None;
    };
    Some(match data.retry_after {
        Some(RetryAfter::Delay(delay)) => Some(delay),
        Some(RetryAfter::DateTime(until)) => until.duration_since(SystemTime::now()).ok(),
        None => None,
    })
}

pub fn rate_limited_message(wait: Option<std::time::Duration>) -> String {
    let minutes = wait.map_or(1, |wait| wait.as_secs().div_ceil(60).max(1));
    diddy_i18n::tn!(
        "Server rate-limited your request for {{count}} minute!",
        "Server rate-limited your request for {{count}} minutes!",
        minutes
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_warnings_speak_of_the_space() {
        assert_eq!(
            LeaveWarning::LastAdminInviteOnly.space_message(),
            "You are the only admin of this invite-only space. Nobody will be able to manage it, \
             and you need a new invite to come back."
        );
        assert_eq!(
            LeaveWarning::InviteOnly.space_message(),
            "This space is invite-only. You need a new invite to come back."
        );
    }

    #[test]
    fn rate_limit_message_rounds_up_to_whole_minutes() {
        use std::time::Duration;
        assert_eq!(
            rate_limited_message(None),
            "Server rate-limited your request for 1 minute!"
        );
        assert_eq!(
            rate_limited_message(Some(Duration::from_secs(5))),
            "Server rate-limited your request for 1 minute!"
        );
        assert_eq!(
            rate_limited_message(Some(Duration::from_secs(61))),
            "Server rate-limited your request for 2 minutes!"
        );
        assert_eq!(
            rate_limited_message(Some(Duration::from_secs(120))),
            "Server rate-limited your request for 2 minutes!"
        );
    }

    #[test]
    fn roles_and_labels() {
        for (level, label) in [
            (CREATOR_POWER, Some("Admin")),
            (150, Some("Admin")),
            (100, Some("Admin")),
            (99, Some("Moderator")),
            (50, Some("Moderator")),
            (49, None),
            (0, None),
            (-1, None),
        ] {
            assert_eq!(
                MemberRole::from_power_level(level).label(),
                label,
                "{level}"
            );
        }
    }

    #[test]
    fn memberships_from_member_events() {
        let alice = "@alice:example.org";
        let admin = "@admin:example.org";
        let of = |state, sender| Membership::from_event(&state, sender, alice);
        assert_eq!(of(MembershipState::Join, alice), Some(Membership::Joined));
        assert_eq!(
            of(MembershipState::Invite, admin),
            Some(Membership::Invited)
        );
        assert_eq!(of(MembershipState::Leave, alice), Some(Membership::Left));
        assert_eq!(of(MembershipState::Leave, admin), Some(Membership::Kicked));
        assert_eq!(of(MembershipState::Ban, admin), Some(Membership::Banned));
        assert_eq!(of(MembershipState::Knock, alice), Some(Membership::Knocked));
    }

    #[test]
    fn member_sort_survives_unknown_values() {
        let sort: MemberSort = serde_json::from_str("\"newest\"").unwrap();
        assert_eq!(sort, MemberSort::Newest);
        let sort: MemberSort = serde_json::from_str("\"by_mood\"").unwrap();
        assert_eq!(sort, MemberSort::AToZ);
        assert_eq!(
            serde_json::to_string(&MemberSort::AToZ).unwrap(),
            "\"a_to_z\""
        );
    }

    #[test]
    fn member_name_falls_back_to_the_local_part() {
        let mut member = MemberSummary {
            user_id: "@alice:example.org".into(),
            display_name: Some("Alice A.".into()),
            avatar_url: None,
            power_level: 0,
            membership: Membership::Joined,
            since: None,
            bot: false,
        };
        assert_eq!(member.name(), "Alice A.");
        member.display_name = Some("  ".into());
        assert_eq!(member.name(), "alice");
        member.display_name = None;
        assert_eq!(member.name(), "alice");
    }

    fn facts(access: JoinAccess, own: i64, others: &[(i64, bool)]) -> LeaveFacts {
        LeaveFacts {
            access,
            own_power_level: own,
            invite_level: 50,
            others: others
                .iter()
                .map(|&(power_level, invited)| OtherMember {
                    power_level,
                    invited,
                })
                .collect(),
        }
    }

    #[test]
    fn last_member_is_warned_whatever_the_rules() {
        for access in [JoinAccess::Public, JoinAccess::InviteOnly] {
            assert_eq!(
                leave_warning(&facts(access, 0, &[])),
                Some(LeaveWarning::LastMember)
            );
            // Somebody who has not accepted yet does not keep the room alive.
            assert_eq!(
                leave_warning(&facts(access, 100, &[(100, true)])),
                Some(LeaveWarning::LastMember)
            );
        }
    }

    #[test]
    fn last_admin_of_an_invite_only_room() {
        use JoinAccess::*;
        assert_eq!(
            leave_warning(&facts(InviteOnly, 100, &[(50, false), (0, false)])),
            Some(LeaveWarning::LastAdminInviteOnly)
        );
        assert_eq!(
            leave_warning(&facts(Knock, CREATOR_POWER, &[(50, false)])),
            Some(LeaveWarning::LastAdminInviteOnly)
        );
        // Another admin, but only an invited one.
        assert_eq!(
            leave_warning(&facts(InviteOnly, 100, &[(50, false), (100, true)])),
            Some(LeaveWarning::LastAdminInviteOnly)
        );
    }

    #[test]
    fn nobody_left_who_may_invite() {
        for access in [JoinAccess::InviteOnly, JoinAccess::Restricted] {
            assert_eq!(
                leave_warning(&facts(access, 100, &[(0, false), (49, false)])),
                Some(LeaveWarning::NobodyCanInvite)
            );
        }
        // Anyone can walk into a public room.
        assert_eq!(
            leave_warning(&facts(JoinAccess::Public, 100, &[(0, false)])),
            Some(LeaveWarning::LastAdmin)
        );
    }

    #[test]
    fn ordinary_leave() {
        use JoinAccess::*;
        let others = [(100, false), (0, false)];
        assert_eq!(leave_warning(&facts(Public, 0, &others)), None);
        assert_eq!(leave_warning(&facts(Restricted, 0, &others)), None);
        assert_eq!(leave_warning(&facts(Public, 100, &others)), None);
        assert_eq!(
            leave_warning(&facts(InviteOnly, 100, &others)),
            Some(LeaveWarning::InviteOnly)
        );
        assert!(!LeaveWarning::InviteOnly.is_severe());
        assert!(LeaveWarning::LastAdminInviteOnly.is_severe());
    }

    #[test]
    fn join_refusals_are_classified() {
        use JoinRefusal::*;
        let classify = |kind: ErrorKind| JoinRefusal::classify(Some(&kind), None, "boom");
        assert_eq!(classify(ErrorKind::NotFound), NotFound);
        assert_eq!(classify(ErrorKind::Forbidden), Forbidden);
        assert_eq!(
            classify(ErrorKind::UnableToAuthorizeJoin),
            NotInAllowedSpace
        );
        assert_eq!(
            classify(ErrorKind::UnsupportedRoomVersion),
            UnsupportedVersion
        );
        assert_eq!(
            JoinRefusal::classify(Some(&ErrorKind::Unknown), Some(502), "No known servers"),
            NoKnownServers
        );
        assert_eq!(
            JoinRefusal::classify(
                Some(&ErrorKind::Unknown),
                Some(502),
                "Failed to fetch alias"
            ),
            ServerGone
        );
        assert_eq!(
            JoinRefusal::classify(None, None, "timed out"),
            Other("timed out".into())
        );
    }

    #[test]
    fn join_messages_name_the_reason() {
        let forbidden = JoinRefusal::Forbidden;
        assert_eq!(
            forbidden.message(Some(JoinAccess::InviteOnly)),
            "This room is invite-only. Ask a member to invite you."
        );
        assert!(forbidden.message(None).contains("invite-only"));
        assert!(
            forbidden
                .message(Some(JoinAccess::Public))
                .contains("banned")
        );
        assert!(
            forbidden
                .message(Some(JoinAccess::Restricted))
                .contains("space")
        );
        assert_eq!(
            JoinRefusal::NotFound.message(None),
            "No room was found at that address."
        );
        assert!(
            JoinRefusal::Other("timed out".into())
                .message(None)
                .ends_with("timed out")
        );
    }

    #[test]
    fn asking_is_offered_where_the_rule_allows_it() {
        let knock = Some(JoinAccess::Knock);
        assert!(JoinRefusal::Forbidden.may_ask(knock));
        // A room that members of a space join freely and others ask for.
        assert!(JoinRefusal::NotInAllowedSpace.may_ask(knock));
        assert!(!JoinRefusal::Forbidden.may_ask(Some(JoinAccess::InviteOnly)));
        assert!(!JoinRefusal::Forbidden.may_ask(None));
        assert!(!JoinRefusal::RateLimited.may_ask(knock));
        let error = anyhow::Error::from(AskFirst { asked: false });
        assert_eq!(
            error.downcast_ref::<AskFirst>(),
            Some(&AskFirst { asked: false })
        );
        assert!(error.to_string().contains("ask to join"));
        assert!(AskFirst { asked: true }.to_string().contains("invite"));
    }

    #[test]
    fn new_room_addresses() {
        let local = |input| alias_local_part(input, "example.org");
        assert_eq!(local("rust"), Ok("rust".into()));
        assert_eq!(local(" #rust "), Ok("rust".into()));
        assert_eq!(local("#rust:example.org"), Ok("rust".into()));
        assert!(local("#rust:other.org").is_err());
        assert!(local("").is_err());
        assert!(local("#").is_err());
        assert!(local("two words").is_err());
        assert!(local("a#b").is_err());
        assert!(local(&"a".repeat(250)).is_err());
    }
}
