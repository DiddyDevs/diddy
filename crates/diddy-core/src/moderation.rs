//! Plain data and rules for moderating a member from their profile card:
//! kicking, banning, unbanning, cancelling invites and changing power
//! levels, and the power tags ("Admin", "Moderator", …) that name the levels.
//! The commands that use them are in `service/moderation.rs`.

use std::collections::BTreeMap;

use crate::membership::CREATOR_POWER;

/// The state event in which Cinny-based clients name power levels.
pub const POWER_TAGS_EVENT: &str = "in.cinny.room.power_level_tags";

/// The name rooms creators are shown with (room version 12 on, where they
/// have unlimited power).
pub const CREATOR_TAG: &str = "Founder";

/// Where the member stands in the room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Standing {
    Joined,
    Invited,
    /// Left by themselves, or was kicked.
    Left,
    Banned,
    Knocked,
    /// Never was in the room, or the server does not tell.
    #[default]
    Unknown,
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

/// A name and colour for a power level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerTag {
    pub name: String,
    /// `#rrggbb`, as the room or the defaults give it.
    pub color: Option<String>,
}

impl PowerTag {
    fn new(name: &str, color: &str) -> Self {
        Self {
            name: name.to_owned(),
            color: Some(color.to_owned()),
        }
    }
}

/// The tags of the previous client for levels the room does not name.
fn default_tags() -> BTreeMap<i64, PowerTag> {
    [
        (9001, PowerTag::new("Goku", "#ff6a00")),
        (150, PowerTag::new("Manager", "#ff6a7f")),
        (101, PowerTag::new("Founder", "#5b5fe0")),
        (100, PowerTag::new("Admin", "#0088ff")),
        (50, PowerTag::new("Moderator", "#2fb556")),
        (0, PowerTag::new("Member", "#91cfdf")),
        (-1, PowerTag::new("Muted", "#888888")),
    ]
    .into_iter()
    .collect()
}

/// A tag for a level that has none: the next lower tag with the level
/// added ("Moderator 75"), or "Team 5" below all of them.
fn fallback_tag(tags: &BTreeMap<i64, PowerTag>, power: i64) -> PowerTag {
    let name = match tags.range(..power).next_back() {
        Some((_, tag)) => format!("{} {power}", tag.name),
        None => format!("Team {power}"),
    };
    PowerTag { name, color: None }
}

/// The power levels a room names, the ones it uses filled in from the
/// defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerTags(BTreeMap<i64, PowerTag>);

impl PowerTags {
    /// `custom` are the room's own tags; every level in `used` gets a default
    /// or fallback tag unless the room names it.
    pub fn new(custom: BTreeMap<i64, PowerTag>, used: impl IntoIterator<Item = i64>) -> Self {
        let defaults = default_tags();
        let mut tags = custom;
        for power in used {
            if power == CREATOR_POWER || tags.contains_key(&power) {
                continue;
            }
            let tag = defaults
                .get(&power)
                .cloned()
                .unwrap_or_else(|| fallback_tag(&defaults, power));
            tags.insert(power, tag);
        }
        Self(tags)
    }

    /// The levels to pick from, highest first.
    pub fn powers(&self) -> Vec<i64> {
        self.0.keys().rev().copied().collect()
    }

    pub fn tag(&self, power: i64) -> PowerTag {
        if power == CREATOR_POWER {
            return PowerTag::new(CREATOR_TAG, "#5b5fe0");
        }
        self.0
            .get(&power)
            .cloned()
            .unwrap_or_else(|| fallback_tag(&self.0, power))
    }
}

/// Reads the content of [`POWER_TAGS_EVENT`]: `{"100": {"name": "Admin",
/// "color": "#0088ff"}, …}`. Entries without a name or with a key that is not
/// a number are skipped.
pub fn parse_power_tags(content: &serde_json::Value) -> BTreeMap<i64, PowerTag> {
    let Some(entries) = content.as_object() else {
        return BTreeMap::new();
    };
    entries
        .iter()
        .filter_map(|(power, tag)| {
            let power = power.trim().parse::<i64>().ok()?;
            let name = tag.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let color = tag.get("color").and_then(|c| c.as_str()).map(str::to_owned);
            Some((
                power,
                PowerTag {
                    name: name.to_owned(),
                    color,
                },
            ))
        })
        .collect()
}

/// What can be done to a member, from the point of view of the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModerationAction {
    Kick,
    Ban,
    Unban,
    CancelInvite,
}

impl ModerationAction {
    /// The menu entry of the card's options.
    pub fn menu_label(self) -> &'static str {
        match self {
            Self::Kick => "Kick from Room",
            Self::Ban => "Ban from Room",
            Self::Unban => "Unban",
            Self::CancelInvite => "Cancel Invite",
        }
    }

    /// The button that confirms it.
    pub fn button(self) -> &'static str {
        match self {
            Self::Kick => "Kick",
            Self::Ban => "Ban",
            Self::Unban => "Unban",
            Self::CancelInvite => "Cancel Invite",
        }
    }

    /// The question of the confirmation, e.g. "Kick Alice?".
    pub fn title(self, name: &str) -> String {
        match self {
            Self::CancelInvite => format!("Cancel the invite of {name}?"),
            action => format!("{} {name}?", action.button()),
        }
    }

    /// What happens, e.g. "Alice will be removed from this room. …".
    pub fn explanation(self, name: &str, space: bool) -> String {
        let place = if space { "space" } else { "room" };
        match self {
            Self::Kick => format!(
                "{name} will be removed from this {place}. They can rejoin if the {place} \
                 allows it."
            ),
            Self::Ban => format!(
                "{name} will be removed from this {place} and cannot rejoin until unbanned."
            ),
            Self::Unban => format!("{name} will be able to join this {place} again."),
            Self::CancelInvite => format!("{name} will no longer be able to join with the invite."),
        }
    }

    /// Whether it takes something away from the member (red buttons).
    pub fn is_critical(self) -> bool {
        matches!(self, Self::Kick | Self::Ban)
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
                "Self Demotion",
                "You are about to demote yourself! You will not be able to regain this power \
                 yourself. Are you sure?",
                "Demote",
            )),
            Self::ConfirmSharedPower => Some((
                "Shared Power",
                "You are promoting the user to have the same power as yourself! You will not be \
                 able to change their power afterward. Are you sure?",
                "Promote",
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
    /// The action the notice offers (Unban, Cancel Invite), if allowed.
    pub action: Option<ModerationAction>,
    /// Green for invites, red for the rest.
    pub positive: bool,
}

/// Everything the profile card needs to know to moderate a member of a room.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberModeration {
    pub room_id: String,
    pub user_id: String,
    pub own_user_id: String,
    pub is_space: bool,
    /// [`CREATOR_POWER`] for room creators.
    pub own_power: i64,
    pub target_power: i64,
    pub own_creator: bool,
    pub target_creator: bool,
    pub levels: ActionLevels,
    pub standing: Standing,
    /// The member event that put the member where they stand.
    pub change: Option<MembershipChange>,
    pub tags: PowerTags,
}

impl MemberModeration {
    fn is_self(&self) -> bool {
        self.user_id == self.own_user_id
    }

    /// Whether the user has more power than the member. Creators outrank
    /// everybody but other creators.
    pub fn outranks(&self) -> bool {
        match (self.own_creator, self.target_creator) {
            (true, true) => false,
            (true, false) => true,
            (false, true) => false,
            (false, false) => self.own_power > self.target_power,
        }
    }

    fn may(&self, level: i64) -> bool {
        self.own_creator || self.own_power >= level
    }

    pub fn may_kick(&self) -> bool {
        !self.is_self()
            && self.standing == Standing::Joined
            && self.may(self.levels.kick)
            && self.outranks()
    }

    pub fn may_ban(&self) -> bool {
        !self.is_self()
            && self.standing != Standing::Banned
            && self.may(self.levels.ban)
            && self.outranks()
    }

    /// Unbanning is a kick of a banned member: it takes both levels.
    pub fn may_unban(&self) -> bool {
        self.standing == Standing::Banned
            && self.may(self.levels.ban)
            && self.may(self.levels.kick)
            && self.outranks()
    }

    pub fn may_cancel_invite(&self) -> bool {
        self.standing == Standing::Invited && self.may(self.levels.kick) && self.outranks()
    }

    /// The moderation entries of the card's options menu, in the previous
    /// client's order. Inviting is offered for every room by the card itself.
    pub fn menu_actions(&self) -> Vec<ModerationAction> {
        [
            (self.may_kick(), ModerationAction::Kick),
            (self.may_ban(), ModerationAction::Ban),
        ]
        .into_iter()
        .filter_map(|(allowed, action)| allowed.then_some(action))
        .collect()
    }

    /// Whether the power chip opens the picker.
    pub fn may_change_power(&self) -> bool {
        !self.target_creator
            && self.may(self.levels.change_power)
            && (self.is_self() || self.outranks())
    }

    /// Whether the user may hand out `power`: nobody may give more than they
    /// have, except creators.
    pub fn may_assign(&self, power: i64) -> bool {
        self.may_change_power() && (self.own_creator || power <= self.own_power)
    }

    /// What picking `power` in the picker leads to.
    pub fn power_change(&self, power: i64) -> PowerChange {
        if power == self.target_power {
            PowerChange::Unchanged
        } else if !self.may_assign(power) {
            PowerChange::NotAllowed
        } else if self.is_self() {
            PowerChange::ConfirmSelfDemotion
        } else if !self.own_creator && power == self.own_power {
            PowerChange::ConfirmSharedPower
        } else {
            PowerChange::Apply
        }
    }

    /// The member's tag, "Founder" for creators.
    pub fn target_tag(&self) -> PowerTag {
        if self.target_creator {
            self.tags.tag(CREATOR_POWER)
        } else {
            self.tags.tag(self.target_power)
        }
    }

    /// The notice for a banned, kicked or invited member. Leaving by oneself
    /// gets none.
    pub fn notice(&self) -> Option<MemberNotice> {
        let change = self.change.clone().unwrap_or_default();
        let by = |label| change.by.clone().map(|by| (label, by));
        let (title, by, action, positive) = match self.standing {
            Standing::Banned => (
                "Banned User",
                by("Banned by:"),
                self.may_unban().then_some(ModerationAction::Unban),
                false,
            ),
            Standing::Left if change.by.as_ref().is_some_and(|by| *by != self.user_id) => {
                ("Kicked User", by("Kicked by:"), None, false)
            }
            Standing::Invited => (
                "Invited User",
                by("Invited by:"),
                self.may_cancel_invite()
                    .then_some(ModerationAction::CancelInvite),
                true,
            ),
            _ => return None,
        };
        Some(MemberNotice {
            title,
            by,
            reason: change.reason.filter(|reason| !reason.trim().is_empty()),
            at_ms: change.at_ms,
            action,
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

    fn member(own_power: i64, target_power: i64, standing: Standing) -> MemberModeration {
        MemberModeration {
            room_id: "!r:x".into(),
            user_id: "@bob:x".into(),
            own_user_id: "@me:x".into(),
            is_space: false,
            own_power,
            target_power,
            own_creator: false,
            target_creator: false,
            levels: ActionLevels::default(),
            standing,
            change: None,
            tags: PowerTags::new(BTreeMap::new(), [0, 50, 100]),
        }
    }

    #[test]
    fn moderators_may_kick_and_ban_members_below_them() {
        let m = member(50, 0, Standing::Joined);
        assert!(m.may_kick());
        assert!(m.may_ban());
        assert_eq!(
            m.menu_actions(),
            [ModerationAction::Kick, ModerationAction::Ban]
        );
    }

    #[test]
    fn equal_power_protects() {
        let m = member(50, 50, Standing::Joined);
        assert!(!m.may_kick());
        assert!(!m.may_ban());
        assert!(m.menu_actions().is_empty());
    }

    #[test]
    fn members_cannot_moderate() {
        let m = member(0, 0, Standing::Joined);
        assert!(m.menu_actions().is_empty());
        assert!(!m.may_change_power());
    }

    #[test]
    fn creators_outrank_everybody_but_creators() {
        let mut m = member(0, 100, Standing::Joined);
        m.own_creator = true;
        m.own_power = CREATOR_POWER;
        assert!(m.may_kick());
        m.target_creator = true;
        assert!(!m.may_kick());
        assert!(!m.may_change_power());
    }

    #[test]
    fn standing_decides_the_actions() {
        assert_eq!(
            member(100, 0, Standing::Left).menu_actions(),
            [ModerationAction::Ban]
        );
        assert_eq!(member(100, 0, Standing::Banned).menu_actions(), []);
        assert!(member(100, 0, Standing::Banned).may_unban());
        assert!(!member(100, 0, Standing::Joined).may_unban());
        assert!(member(50, 0, Standing::Invited).may_cancel_invite());
        assert!(!member(0, 0, Standing::Invited).may_cancel_invite());
    }

    #[test]
    fn nobody_moderates_themselves() {
        let mut m = member(100, 100, Standing::Joined);
        m.user_id = m.own_user_id.clone();
        assert!(m.menu_actions().is_empty());
        // But they may lower their own level.
        assert!(m.may_change_power());
        assert_eq!(m.power_change(50), PowerChange::ConfirmSelfDemotion);
        assert_eq!(m.power_change(100), PowerChange::Unchanged);
    }

    #[test]
    fn power_changes() {
        let m = member(100, 0, Standing::Joined);
        assert_eq!(m.power_change(0), PowerChange::Unchanged);
        assert_eq!(m.power_change(50), PowerChange::Apply);
        assert_eq!(m.power_change(100), PowerChange::ConfirmSharedPower);
        assert_eq!(m.power_change(150), PowerChange::NotAllowed);

        let mut creator = m.clone();
        creator.own_creator = true;
        creator.own_power = CREATOR_POWER;
        assert_eq!(creator.power_change(150), PowerChange::Apply);
        assert_eq!(creator.power_change(100), PowerChange::Apply);

        // Needs the level for the power levels event.
        let mut low = member(60, 0, Standing::Joined);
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

    #[test]
    fn tags_fill_in_defaults_and_fallbacks() {
        let custom = BTreeMap::from([(100, PowerTag::new("Boss", "#ffffff"))]);
        let tags = PowerTags::new(custom, [0, 50, 75, 100, -5, CREATOR_POWER]);
        assert_eq!(tags.powers(), [100, 75, 50, 0, -5]);
        assert_eq!(tags.tag(100).name, "Boss");
        assert_eq!(tags.tag(50).name, "Moderator");
        assert_eq!(tags.tag(75).name, "Moderator 75");
        assert_eq!(tags.tag(-5).name, "Team -5");
        assert_eq!(tags.tag(CREATOR_POWER).name, "Founder");
        // A level nobody uses still gets a name.
        assert_eq!(tags.tag(60).name, "Moderator 60");
    }

    #[test]
    fn parses_room_tags() {
        let content = serde_json::json!({
            "100": {"name": "Admin", "color": "#0088ff"},
            "20": {"name": " Helper "},
            "x": {"name": "Broken"},
            "30": {"name": ""},
            "40": {"color": "#000000"},
        });
        let tags = parse_power_tags(&content);
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[&20].name, "Helper");
        assert_eq!(tags[&100].color.as_deref(), Some("#0088ff"));
        assert!(parse_power_tags(&serde_json::json!([1, 2])).is_empty());
    }

    #[test]
    fn notices() {
        let mut banned = member(100, 0, Standing::Banned);
        banned.change = Some(MembershipChange {
            by: Some("@mod:x".into()),
            reason: Some("spam".into()),
            at_ms: Some(1),
        });
        let notice = banned.notice().unwrap();
        assert_eq!(notice.title, "Banned User");
        assert_eq!(notice.by, Some(("Banned by:", "@mod:x".to_owned())));
        assert_eq!(notice.reason.as_deref(), Some("spam"));
        assert_eq!(notice.action, Some(ModerationAction::Unban));

        let mut left = member(0, 0, Standing::Left);
        left.change = Some(MembershipChange {
            by: Some("@bob:x".into()),
            ..Default::default()
        });
        assert_eq!(left.notice(), None, "left by themselves");
        left.change.as_mut().unwrap().by = Some("@mod:x".into());
        let kicked = left.notice().unwrap();
        assert_eq!(kicked.title, "Kicked User");
        assert_eq!(kicked.action, None);

        let invited = member(0, 0, Standing::Invited).notice().unwrap();
        assert!(invited.positive);
        assert_eq!(invited.action, None, "members cannot cancel invites");
        assert_eq!(member(0, 0, Standing::Joined).notice(), None);
    }

    #[test]
    fn wording() {
        assert_eq!(ModerationAction::Kick.title("Bob"), "Kick Bob?");
        assert_eq!(
            ModerationAction::Ban.explanation("Bob", true),
            "Bob will be removed from this space and cannot rejoin until unbanned."
        );
        assert_eq!(reason_of("  "), None);
        assert_eq!(reason_of(" spam "), Some("spam".into()));
    }
}
