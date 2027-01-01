//! Rules for moderating one member from their profile card: which of
//! kick, ban, unban and cancelling the invite the user may do, what a power
//! level change needs to ask first, and the notice for banned, kicked and
//! invited members. The requests are in `service/member_moderation.rs` and
//! `service/slash.rs` ([`ModerationAction`] is shared with the commands).

use crate::membership::{CREATOR_POWER, Membership};
use crate::moderation::ModerationAction;
use crate::senders::{PowerTag, RoomSenders};
use diddy_i18n::{t, tc};

/// Where the member stands in the room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MemberStanding {
    Joined,
    Invited,
    /// Left by themselves, was kicked or never was in the room.
    Left,
    Banned,
    Knocked,
    /// The server does not tell.
    #[default]
    Unknown,
}

impl From<Membership> for MemberStanding {
    fn from(membership: Membership) -> Self {
        match membership {
            Membership::Joined => Self::Joined,
            Membership::Invited => Self::Invited,
            Membership::Knocked => Self::Knocked,
            Membership::Left | Membership::Kicked => Self::Left,
            Membership::Banned => Self::Banned,
        }
    }
}

/// The last membership change: who made it, why and when.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MembershipChange {
    pub by: Option<String>,
    pub reason: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub at_ms: Option<u64>,
}

/// The levels the room requires for each moderation action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionLevels {
    pub kick: i64,
    pub ban: i64,
    pub invite: i64,
    /// Needed to send `m.room.power_levels`.
    pub change_power: i64,
}

impl Default for ActionLevels {
    /// What the spec assumes without a power levels event.
    fn default() -> Self {
        Self {
            kick: 50,
            ban: 50,
            invite: 0,
            change_power: 50,
        }
    }
}

/// What the user's own level in a room lets them do to others there: what the
/// profile card and the member list offer. Nothing of it applies to
/// themselves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moderator {
    /// [`CREATOR_POWER`] for room creators with unlimited power.
    pub own_power: i64,
    pub levels: ActionLevels,
}

impl Moderator {
    /// Whether the user has the level an action takes and more power than
    /// somebody with `power`.
    fn above(self, level: i64, power: i64) -> bool {
        self.own_power >= level && self.own_power > power
    }

    pub fn may_kick(self, power: i64, standing: MemberStanding) -> bool {
        standing == MemberStanding::Joined && self.above(self.levels.kick, power)
    }

    pub fn may_ban(self, power: i64, standing: MemberStanding) -> bool {
        standing != MemberStanding::Banned && self.above(self.levels.ban, power)
    }

    /// Whether the user may answer a request to join with an invite.
    pub fn may_let_in(self, standing: MemberStanding) -> bool {
        standing == MemberStanding::Knocked && self.own_power >= self.levels.invite
    }

    /// Whether the user may refuse a request to join, which is a kick.
    pub fn may_turn_down(self, power: i64, standing: MemberStanding) -> bool {
        standing == MemberStanding::Knocked && self.above(self.levels.kick, power)
    }

    /// The moderation entries of a person's menu, in the previous client's
    /// order. Inviting is offered apart from these.
    pub fn menu_actions(self, power: i64, standing: MemberStanding) -> Vec<ModerationAction> {
        [
            (self.may_kick(power, standing), ModerationAction::Kick),
            (self.may_ban(power, standing), ModerationAction::Ban),
        ]
        .into_iter()
        .filter_map(|(allowed, action)| allowed.then_some(action))
        .collect()
    }
}

/// The menu entry of the card's options for `action`.
pub fn menu_label(action: ModerationAction) -> &'static str {
    match action {
        ModerationAction::Invite => t!("Invite to Room"),
        ModerationAction::Kick => t!("Kick from Room"),
        ModerationAction::Ban => t!("Ban from Room"),
        ModerationAction::Unban => tc!("button", "Unban"),
        ModerationAction::Disinvite => t!("Cancel Invite"),
    }
}

/// The button that confirms `action`.
pub fn button_label(action: ModerationAction) -> &'static str {
    match action {
        ModerationAction::Invite => tc!("button", "Invite"),
        ModerationAction::Kick => tc!("button", "Kick"),
        ModerationAction::Ban => tc!("button", "Ban"),
        ModerationAction::Unban => tc!("button", "Unban"),
        ModerationAction::Disinvite => t!("Cancel Invite"),
    }
}

/// The question of the confirmation, e.g. "Kick Alice?".
pub fn confirm_title(action: ModerationAction, name: &str) -> String {
    match action {
        ModerationAction::Invite => t!("Invite {{name}}?", name = name),
        ModerationAction::Kick => t!("Kick {{name}}?", name = name),
        ModerationAction::Ban => t!("Ban {{name}}?", name = name),
        ModerationAction::Unban => t!("Unban {{name}}?", name = name),
        ModerationAction::Disinvite => t!("Cancel the invite of {{name}}?", name = name),
    }
}

/// What happens, e.g. "Alice will be removed from this room. …".
pub fn confirm_text(action: ModerationAction, name: &str, space: bool) -> String {
    use ModerationAction as A;
    match (action, space) {
        (A::Invite, false) => t!("{{name}} will be invited back to this room.", name = name),
        (A::Invite, true) => t!("{{name}} will be invited back to this space.", name = name),
        (A::Kick, false) => t!(
            "{{name}} will be removed from this room. They can rejoin if the room allows it.",
            name = name
        ),
        (A::Kick, true) => t!(
            "{{name}} will be removed from this space. They can rejoin if the space allows it.",
            name = name
        ),
        (A::Ban, false) => t!(
            "{{name}} will be removed from this room and cannot rejoin until unbanned.",
            name = name
        ),
        (A::Ban, true) => t!(
            "{{name}} will be removed from this space and cannot rejoin until unbanned.",
            name = name
        ),
        (A::Unban, false) => t!(
            "{{name}} will be able to join this room again.",
            name = name
        ),
        (A::Unban, true) => t!(
            "{{name}} will be able to join this space again.",
            name = name
        ),
        (A::Disinvite, _) => t!(
            "{{name}} will no longer be able to join with the invite.",
            name = name
        ),
    }
}

/// What a request to change a member's level needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerChange {
    /// The member already has that level.
    Unchanged,
    /// The user may not give that level, or may not change this member.
    NotAllowed,
    /// The user lowers their own level, which they cannot undo.
    ConfirmSelfDemotion,
    /// The member gets the user's own level and is out of reach afterwards.
    ConfirmSharedPower,
    Apply,
}

impl PowerChange {
    /// Title, text and button of the confirmation, if one is needed.
    pub fn confirmation(self) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::ConfirmSelfDemotion => Some((
                t!("Self Demotion"),
                t!("You are lowering your own level and cannot raise it again yourself. Go ahead?"),
                t!("Demote"),
            )),
            Self::ConfirmSharedPower => Some((
                t!("Shared Power"),
                t!(
                    "You are giving them the same level as yours. After that you cannot lower it again. Go ahead?"
                ),
                t!("Promote"),
            )),
            _ => None,
        }
    }
}

/// A notice on the card about how the member left or was let in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberNotice {
    pub title: &'static str,
    /// "Banned by:" and the user ID, if known.
    pub by: Option<(&'static str, String)>,
    pub reason: Option<String>,
    pub at_ms: Option<u64>,
    /// What the notice offers (Unban, Cancel Invite, Let In), if allowed.
    pub actions: Vec<NoticeAction>,
    /// Green for invites and people who ask for one, red for the rest.
    pub positive: bool,
}

/// A button on a [`MemberNotice`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeAction {
    pub action: ModerationAction,
    pub label: &'static str,
    /// The one that stands out.
    pub primary: bool,
}

/// Everything the profile card needs to know to moderate a member of a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberModeration {
    pub room_id: String,
    pub user_id: String,
    pub own_user_id: String,
    pub is_space: bool,
    /// [`CREATOR_POWER`] for room creators with unlimited power, which only
    /// rooms from version 12 on have.
    pub own_power: i64,
    pub target_power: i64,
    pub levels: ActionLevels,
    /// Whether the user may delete what others wrote.
    pub may_delete_messages: bool,
    pub standing: MemberStanding,
    /// The member event that put the member where they stand.
    pub change: Option<MembershipChange>,
    /// The room's power tags and levels.
    pub senders: RoomSenders,
}

impl MemberModeration {
    fn is_self(&self) -> bool {
        self.user_id == self.own_user_id
    }

    fn own_creator(&self) -> bool {
        self.own_power == CREATOR_POWER
    }

    /// Whether nobody can change the member's role or remove them.
    pub fn target_creator(&self) -> bool {
        self.target_power == CREATOR_POWER
    }

    /// Whether the user has more power than the member. Creators outrank
    /// everybody but other creators, as no level reaches theirs.
    pub fn outranks(&self) -> bool {
        self.own_power > self.target_power
    }

    fn may(&self, level: i64) -> bool {
        self.own_power >= level
    }

    fn moderator(&self) -> Moderator {
        Moderator {
            own_power: self.own_power,
            levels: self.levels,
        }
    }

    pub fn may_kick(&self) -> bool {
        !self.is_self() && self.moderator().may_kick(self.target_power, self.standing)
    }

    pub fn may_ban(&self) -> bool {
        !self.is_self() && self.moderator().may_ban(self.target_power, self.standing)
    }

    /// Unbanning is a kick of a banned member: it takes both levels.
    pub fn may_unban(&self) -> bool {
        self.standing == MemberStanding::Banned
            && self.may(self.levels.ban)
            && self.may(self.levels.kick)
            && self.outranks()
    }

    pub fn may_cancel_invite(&self) -> bool {
        self.standing == MemberStanding::Invited && self.may(self.levels.kick) && self.outranks()
    }

    /// Whether the user may answer a request to join with an invite.
    pub fn may_let_in(&self) -> bool {
        self.moderator().may_let_in(self.standing)
    }

    /// Whether the user may refuse a request to join, which is a kick.
    pub fn may_turn_down(&self) -> bool {
        self.moderator()
            .may_turn_down(self.target_power, self.standing)
    }

    /// The moderation entries of the card's options menu. Inviting is offered
    /// for every room by the card itself.
    pub fn menu_actions(&self) -> Vec<ModerationAction> {
        if self.is_self() {
            return Vec::new();
        }
        self.moderator()
            .menu_actions(self.target_power, self.standing)
    }

    /// Whether the power chip opens the picker.
    pub fn may_change_power(&self) -> bool {
        !self.target_creator()
            && self.may(self.levels.change_power)
            && (self.is_self() || self.outranks())
    }

    /// Whether the user may hand out `power`: nobody may give more than they
    /// have, except creators.
    pub fn may_assign(&self, power: i64) -> bool {
        self.may_change_power() && (self.own_creator() || power <= self.own_power)
    }

    /// What picking `power` in the picker leads to.
    pub fn power_change(&self, power: i64) -> PowerChange {
        if power == self.target_power {
            PowerChange::Unchanged
        } else if !self.may_assign(power) {
            PowerChange::NotAllowed
        } else if self.is_self() {
            PowerChange::ConfirmSelfDemotion
        } else if !self.own_creator() && power == self.own_power {
            PowerChange::ConfirmSharedPower
        } else {
            PowerChange::Apply
        }
    }

    /// The member's tag, "Founder" for creators.
    fn target_tag(&self) -> PowerTag {
        self.senders.tag_of(&self.user_id)
    }

    /// What the card says of the member's role, and its colour. Whoever is not
    /// in the room is no "Member" of it, but keeps the role they were given.
    pub fn role(&self) -> (String, Option<String>) {
        let away = !matches!(
            self.standing,
            MemberStanding::Joined | MemberStanding::Unknown
        );
        if away && self.senders.is_ordinary(&self.user_id) {
            let text = if self.is_space {
                t!("Not in this space")
            } else {
                t!("Not in this room")
            };
            return (text.to_owned(), None);
        }
        let tag = self.target_tag();
        (tag.label(), tag.color)
    }

    /// The levels of the power picker, highest first, with their tags.
    pub fn power_choices(&self) -> Vec<(i64, PowerTag)> {
        self.senders.levels()
    }

    /// The notice for somebody who was banned, kicked or invited, or who asks
    /// to join. Leaving by oneself
    /// gets none.
    pub fn notice(&self) -> Option<MemberNotice> {
        let change = self.change.clone().unwrap_or_default();
        let by = |label| change.by.clone().map(|by| (label, by));
        let offer = |allowed: bool, action, label, primary| {
            allowed.then_some(NoticeAction {
                action,
                label,
                primary,
            })
        };
        let unban = ModerationAction::Unban;
        let disinvite = ModerationAction::Disinvite;
        let (title, by, actions, positive) = match self.standing {
            MemberStanding::Banned => (
                t!("Banned User"),
                by(t!("Banned by:")),
                [
                    offer(self.may_unban(), unban, button_label(unban), true),
                    None,
                ],
                false,
            ),
            MemberStanding::Left if change.by.as_ref().is_some_and(|by| *by != self.user_id) => {
                (t!("Kicked User"), by(t!("Kicked by:")), [None, None], false)
            }
            MemberStanding::Invited => (
                t!("Invited User"),
                by(t!("Invited by:")),
                [
                    offer(
                        self.may_cancel_invite(),
                        disinvite,
                        button_label(disinvite),
                        false,
                    ),
                    None,
                ],
                true,
            ),
            MemberStanding::Knocked => (
                t!("Asks to Join"),
                None,
                [
                    offer(
                        self.may_let_in(),
                        ModerationAction::Invite,
                        t!("Let In"),
                        true,
                    ),
                    offer(
                        self.may_turn_down(),
                        ModerationAction::Kick,
                        t!("Turn Down"),
                        false,
                    ),
                ],
                true,
            ),
            _ => return None,
        };
        Some(MemberNotice {
            title,
            by,
            reason: change.reason.filter(|reason| !reason.trim().is_empty()),
            at_ms: change.at_ms,
            actions: actions.into_iter().flatten().collect(),
            positive,
        })
    }
}

/// The reason as typed: trimmed, and none if empty.
pub fn reason_of(input: &str) -> Option<String> {
    Some(input.trim().to_owned()).filter(|reason| !reason.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(own_power: i64, target_power: i64, standing: MemberStanding) -> MemberModeration {
        MemberModeration {
            room_id: "!r:x".into(),
            user_id: "@bob:x".into(),
            own_user_id: "@me:x".into(),
            is_space: false,
            own_power,
            target_power,
            levels: ActionLevels::default(),
            may_delete_messages: false,
            standing,
            change: None,
            senders: RoomSenders::default(),
        }
    }

    #[test]
    fn moderators_may_kick_and_ban_members_below_them() {
        let m = member(50, 0, MemberStanding::Joined);
        assert!(m.may_kick());
        assert!(m.may_ban());
        assert_eq!(
            m.menu_actions(),
            [ModerationAction::Kick, ModerationAction::Ban]
        );
    }

    #[test]
    fn only_members_are_called_members() {
        use MemberStanding::*;

        let senders = |levels| {
            RoomSenders::new(
                &levels,
                &serde_json::Value::Null,
                Default::default(),
                Default::default(),
                Vec::new(),
            )
        };
        let bob = |standing| MemberModeration {
            senders: senders(serde_json::json!({})),
            ..member(0, 0, standing)
        };
        let role = |standing| bob(standing).role().0;
        assert_eq!(role(Joined), "Member");
        for away in [Invited, Left, Banned, Knocked] {
            assert_eq!(role(away), "Not in this room", "{away:?}");
        }
        // Nothing is claimed while the server does not tell.
        assert_eq!(role(Unknown), "Member");

        let mut left = bob(Left);
        left.is_space = true;
        assert_eq!(left.role(), ("Not in this space".to_owned(), None));
        // The role of somebody who left waits for them.
        left.senders = senders(serde_json::json!({ "users": { "@bob:x": 50 } }));
        assert_eq!(left.role().0, "Moderator");
    }

    #[test]
    fn equal_power_protects() {
        for level in [50, 100] {
            let m = member(level, level, MemberStanding::Joined);
            assert!(!m.may_kick());
            assert!(!m.may_ban());
            assert!(m.menu_actions().is_empty());
        }
    }

    #[test]
    fn members_cannot_moderate() {
        let m = member(0, 0, MemberStanding::Joined);
        assert!(m.menu_actions().is_empty());
        assert!(!m.may_change_power());
    }

    #[test]
    fn creators_outrank_everybody_but_creators() {
        let mut m = member(CREATOR_POWER, 100, MemberStanding::Joined);
        assert!(m.may_kick());
        m.target_power = CREATOR_POWER;
        assert!(!m.may_kick());
        assert!(!m.may_change_power());
    }

    #[test]
    fn the_member_list_offers_what_the_card_offers() {
        let moderator = Moderator {
            own_power: 50,
            levels: ActionLevels::default(),
        };
        let menu = |power, membership: Membership| moderator.menu_actions(power, membership.into());
        assert_eq!(
            menu(0, Membership::Joined),
            [ModerationAction::Kick, ModerationAction::Ban]
        );
        assert_eq!(menu(50, Membership::Joined), []);
        assert_eq!(menu(0, Membership::Kicked), [ModerationAction::Ban]);
        assert_eq!(menu(0, Membership::Banned), []);
        assert!(moderator.may_let_in(Membership::Knocked.into()));
        assert!(moderator.may_turn_down(0, Membership::Knocked.into()));
        assert!(!moderator.may_turn_down(0, Membership::Joined.into()));
        // Everybody may invite by default, but not turn somebody down.
        let member = Moderator::default();
        assert!(member.may_let_in(MemberStanding::Knocked));
        assert!(!member.may_turn_down(0, MemberStanding::Knocked));
        assert_eq!(member.menu_actions(0, MemberStanding::Joined), []);
    }

    #[test]
    fn standing_decides_the_actions() {
        assert_eq!(
            member(100, 0, MemberStanding::Left).menu_actions(),
            [ModerationAction::Ban]
        );
        assert_eq!(member(100, 0, MemberStanding::Banned).menu_actions(), []);
        assert!(member(100, 0, MemberStanding::Banned).may_unban());
        assert!(!member(100, 0, MemberStanding::Joined).may_unban());
        assert!(member(50, 0, MemberStanding::Invited).may_cancel_invite());
        assert!(!member(0, 0, MemberStanding::Invited).may_cancel_invite());
    }

    #[test]
    fn nobody_moderates_themselves() {
        let mut m = member(100, 100, MemberStanding::Joined);
        m.user_id = m.own_user_id.clone();
        assert!(m.menu_actions().is_empty());
        // But they may lower their own level.
        assert!(m.may_change_power());
        assert_eq!(m.power_change(50), PowerChange::ConfirmSelfDemotion);
        assert_eq!(m.power_change(100), PowerChange::Unchanged);
    }

    #[test]
    fn power_changes() {
        let m = member(100, 0, MemberStanding::Joined);
        assert_eq!(m.power_change(0), PowerChange::Unchanged);
        assert_eq!(m.power_change(50), PowerChange::Apply);
        assert_eq!(m.power_change(100), PowerChange::ConfirmSharedPower);
        assert_eq!(m.power_change(150), PowerChange::NotAllowed);

        let mut creator = m.clone();
        creator.own_power = CREATOR_POWER;
        assert_eq!(creator.power_change(150), PowerChange::Apply);
        assert_eq!(creator.power_change(100), PowerChange::Apply);

        // Needs the level for the power levels event.
        let mut low = member(60, 0, MemberStanding::Joined);
        low.levels.change_power = 100;
        assert_eq!(low.power_change(50), PowerChange::NotAllowed);
    }

    #[test]
    fn confirmations_have_the_old_wording() {
        let (title, _, button) = PowerChange::ConfirmSelfDemotion.confirmation().unwrap();
        assert_eq!((title, button), ("Self Demotion", "Demote"));
        let (title, _, button) = PowerChange::ConfirmSharedPower.confirmation().unwrap();
        assert_eq!((title, button), ("Shared Power", "Promote"));
        assert!(PowerChange::Apply.confirmation().is_none());
    }

    fn offered(notice: &MemberNotice) -> Vec<ModerationAction> {
        notice.actions.iter().map(|offer| offer.action).collect()
    }

    #[test]
    fn a_request_to_join_can_be_answered() {
        let of = |own_power| {
            let mut asks = member(own_power, 0, MemberStanding::Knocked);
            asks.change = Some(MembershipChange {
                by: Some("@bob:x".into()),
                reason: Some("I like gardens".into()),
                at_ms: Some(1),
            });
            asks.notice().unwrap()
        };
        let notice = of(50);
        assert_eq!(notice.title, "Asks to Join");
        assert_eq!(notice.by, None, "they asked themselves");
        assert_eq!(notice.reason.as_deref(), Some("I like gardens"));
        assert_eq!(
            offered(&notice),
            [ModerationAction::Invite, ModerationAction::Kick]
        );
        // Everybody may invite by default, but not kick.
        assert_eq!(offered(&of(0)), [ModerationAction::Invite]);
        let mut strict = member(0, 0, MemberStanding::Knocked);
        strict.levels.invite = 50;
        assert_eq!(offered(&strict.notice().unwrap()), []);
        assert!(!member(100, 0, MemberStanding::Left).may_let_in());
    }

    #[test]
    fn notices() {
        let mut banned = member(100, 0, MemberStanding::Banned);
        banned.change = Some(MembershipChange {
            by: Some("@mod:x".into()),
            reason: Some("spam".into()),
            at_ms: Some(1),
        });
        let notice = banned.notice().unwrap();
        assert_eq!(notice.title, "Banned User");
        assert_eq!(notice.by, Some(("Banned by:", "@mod:x".to_owned())));
        assert_eq!(notice.reason.as_deref(), Some("spam"));
        assert_eq!(offered(&notice), [ModerationAction::Unban]);

        let mut left = member(0, 0, MemberStanding::Left);
        left.change = Some(MembershipChange {
            by: Some("@bob:x".into()),
            ..Default::default()
        });
        assert_eq!(left.notice(), None, "left by themselves");
        left.change.as_mut().unwrap().by = Some("@mod:x".into());
        let kicked = left.notice().unwrap();
        assert_eq!(kicked.title, "Kicked User");
        assert_eq!(offered(&kicked), []);

        let invited = member(0, 0, MemberStanding::Invited).notice().unwrap();
        assert!(invited.positive);
        assert_eq!(offered(&invited), [], "members cannot cancel invites");
        assert_eq!(member(0, 0, MemberStanding::Joined).notice(), None);
    }

    #[test]
    fn wording() {
        assert_eq!(confirm_title(ModerationAction::Kick, "Bob"), "Kick Bob?");
        assert_eq!(
            confirm_text(ModerationAction::Ban, "Bob", true),
            "Bob will be removed from this space and cannot rejoin until unbanned."
        );
        assert_eq!(reason_of("  "), None);
        assert_eq!(reason_of(" spam "), Some("spam".into()));
    }
}
