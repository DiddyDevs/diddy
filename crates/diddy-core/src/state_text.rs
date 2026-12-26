use diddy_i18n::t;
use matrix_sdk_ui::timeline::{AnyOtherStateEventContentChange, MembershipChange};

/// What a state row is about; the UI picks its icon from this and the run
/// summary ("4 joined · 2 invited") counts by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateKind {
    Join,
    Leave,
    Invite,
    /// A request to join, or the answer to one.
    Knock,
    InviteRejected,
    Kick,
    Ban,
    Unban,
    NameChange,
    AvatarChange,
    RoomName,
    RoomTopic,
    RoomAvatar,
    CallStarted,
    /// Someone's device joined a call (`org.matrix.msc3401.call.member`).
    CallJoined,
    /// Someone's device left a call.
    CallEnded,
    Other,
}

/// A piece of a state row's text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateSpan {
    Text(String),
    /// A person's name, shown in bold.
    Name(String),
}

/// A state row: what happened and the sentence that tells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateContent {
    pub kind: StateKind,
    pub sentence: StateSentence,
}

/// What a state row says, without the words: [`StateContent::spans`] words it
/// in the language on screen, so a change of language reaches rows that are
/// already loaded. The strings are people's names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateSentence {
    JoinedRoom {
        name: String,
    },
    LeftRoom {
        name: String,
    },
    Banned {
        actor: String,
        target: String,
    },
    Unbanned {
        actor: String,
        target: String,
    },
    Kicked {
        actor: String,
        target: String,
    },
    Invited {
        actor: String,
        target: String,
    },
    RejectedInvitation {
        name: String,
    },
    RevokedInvite {
        actor: String,
        target: String,
    },
    Knocked {
        name: String,
    },
    AcceptedKnock {
        actor: String,
        target: String,
    },
    RetractedKnock {
        name: String,
    },
    DeniedKnock {
        actor: String,
        target: String,
    },
    NoChange,
    ChangedDisplayName {
        old: String,
        new: String,
    },
    RemovedDisplayName {
        name: String,
    },
    ChangedAvatar {
        name: String,
    },
    RemovedAvatar {
        name: String,
    },
    StartedCall {
        name: String,
    },
    JoinedCall {
        name: String,
    },
    EndedCall {
        name: String,
    },
    /// A change to the room by `name`.
    Room {
        name: String,
        change: RoomChange,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoomChange {
    Name,
    Topic,
    Avatar,
    Created,
    Encrypted,
    Address,
    HistoryVisibility,
    JoinRules,
    GuestAccess,
    Permissions,
    PinnedMessages,
    Upgraded,
    SpaceStructure,
    Settings,
}

impl StateContent {
    /// The sentence in pieces, with the names apart to set them bold.
    pub fn spans(&self) -> Vec<StateSpan> {
        use StateSentence as S;
        let one = |template: &str, name: &str| split(template, &[("name", name)]);
        let two = |template: &str, actor: &str, target: &str| {
            split(template, &[("actor", actor), ("target", target)])
        };
        match &self.sentence {
            S::JoinedRoom { name } => one(t!("{{name}} joined the room"), name),
            S::LeftRoom { name } => one(t!("{{name}} left the room"), name),
            S::Banned { actor, target } => two(t!("{{actor}} banned {{target}}"), actor, target),
            S::Unbanned { actor, target } => {
                two(t!("{{actor}} unbanned {{target}}"), actor, target)
            }
            S::Kicked { actor, target } => two(t!("{{actor}} kicked {{target}}"), actor, target),
            S::Invited { actor, target } => two(t!("{{actor}} invited {{target}}"), actor, target),
            S::RejectedInvitation { name } => one(t!("{{name}} rejected the invitation"), name),
            S::RevokedInvite { actor, target } => {
                two(t!("{{actor}} revoked {{target}}'s invite"), actor, target)
            }
            S::Knocked { name } => one(t!("{{name}} asked to join the room"), name),
            S::AcceptedKnock { actor, target } => two(
                t!("{{actor}} accepted {{target}}'s join request"),
                actor,
                target,
            ),
            S::RetractedKnock { name } => one(t!("{{name}} took back their request to join"), name),
            S::DeniedKnock { actor, target } => two(
                t!("{{actor}} rejected {{target}}'s join request"),
                actor,
                target,
            ),
            S::NoChange => split(t!("Membership event with no changes"), &[]),
            S::ChangedDisplayName { old, new } => split(
                t!("{{old}} changed display name to {{new}}"),
                &[("old", old), ("new", new)],
            ),
            S::RemovedDisplayName { name } => one(t!("{{name}} removed their display name"), name),
            S::ChangedAvatar { name } => one(t!("{{name}} changed their avatar"), name),
            S::RemovedAvatar { name } => one(t!("{{name}} removed their avatar"), name),
            S::StartedCall { name } => one(t!("{{name}} started a call"), name),
            S::JoinedCall { name } => one(t!("{{name}} joined the call"), name),
            S::EndedCall { name } => one(t!("{{name}} ended the call"), name),
            S::Room { name, change } => one(room_change_template(*change), name),
        }
    }

    /// The sentence without any styling, for previews and copying.
    pub fn to_plain(&self) -> String {
        self.spans()
            .into_iter()
            .map(|span| match span {
                StateSpan::Text(text) | StateSpan::Name(text) => text,
            })
            .collect()
    }
}

fn room_change_template(change: RoomChange) -> &'static str {
    use RoomChange as C;
    match change {
        C::Name => t!("{{name}} changed room name"),
        C::Topic => t!("{{name}} changed room topic"),
        C::Avatar => t!("{{name}} changed room avatar"),
        C::Created => t!("{{name}} created the room"),
        C::Encrypted => t!("{{name}} turned on end-to-end encryption"),
        C::Address => t!("{{name}} changed the room address"),
        C::HistoryVisibility => t!("{{name}} changed who can read the history"),
        C::JoinRules => t!("{{name}} changed who can join the room"),
        C::GuestAccess => t!("{{name}} changed guest access"),
        C::Permissions => t!("{{name}} changed the permissions"),
        C::PinnedMessages => t!("{{name}} changed the pinned messages"),
        C::Upgraded => t!("{{name}} upgraded this room"),
        C::SpaceStructure => t!("{{name}} changed the space structure"),
        C::Settings => t!("{{name}} updated the room settings"),
    }
}

/// `template` cut at its `{{key}}` placeholders, each replaced by the name
/// `names` has for it. Only the template is searched, so whatever a name
/// holds, it stays one span.
fn split(template: &str, names: &[(&str, &str)]) -> Vec<StateSpan> {
    let mut spans = Vec::new();
    let mut text = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        text.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let found = after.find("}}").and_then(|end| {
            let key = after[..end].trim();
            names
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (end, *value))
        });
        match found {
            Some((end, value)) => {
                if !text.is_empty() {
                    spans.push(StateSpan::Text(std::mem::take(&mut text)));
                }
                spans.push(StateSpan::Name(value.to_owned()));
                rest = &after[end + 2..];
            }
            None => {
                text.push_str("{{");
                rest = after;
            }
        }
    }
    text.push_str(rest);
    if !text.is_empty() {
        spans.push(StateSpan::Text(text));
    }
    spans
}

fn state(kind: StateKind, sentence: StateSentence) -> StateContent {
    StateContent { kind, sentence }
}

/// `actor` sent the `m.room.member` event, `target` is the member it is about.
pub(crate) fn membership(
    change: Option<MembershipChange>,
    actor: &str,
    target: &str,
) -> StateContent {
    use MembershipChange::*;
    use StateKind as K;
    use StateSentence as S;
    let actor = actor.to_owned();
    let target = target.to_owned();
    let name = target.clone();
    match change {
        Some(Joined | InvitationAccepted) => state(K::Join, S::JoinedRoom { name }),
        Some(Left) => state(K::Leave, S::LeftRoom { name }),
        Some(Banned | KickedAndBanned) => state(K::Ban, S::Banned { actor, target }),
        Some(Unbanned) => state(K::Unban, S::Unbanned { actor, target }),
        Some(Kicked) => state(K::Kick, S::Kicked { actor, target }),
        Some(Invited) => state(K::Invite, S::Invited { actor, target }),
        Some(InvitationRejected) => state(K::InviteRejected, S::RejectedInvitation { name }),
        Some(InvitationRevoked) => state(K::InviteRejected, S::RevokedInvite { actor, target }),
        Some(Knocked) => state(K::Knock, S::Knocked { name }),
        Some(KnockAccepted) => state(K::Invite, S::AcceptedKnock { actor, target }),
        Some(KnockRetracted) => state(K::InviteRejected, S::RetractedKnock { name }),
        Some(KnockDenied) => state(K::InviteRejected, S::DeniedKnock { actor, target }),
        Some(None | Error | NotImplemented) | Option::None => state(K::Other, S::NoChange),
    }
}

/// `old_name` is the name before the change; `new_name` is `Some(None)` if the
/// display name was removed and `None` if it did not change. `avatar` is
/// `Some(true)` if an avatar was set and `Some(false)` if it was removed.
pub(crate) fn profile_change(
    old_name: &str,
    new_name: Option<Option<&str>>,
    avatar: Option<bool>,
) -> StateContent {
    use StateKind as K;
    use StateSentence as S;
    let name = old_name.to_owned();
    match (new_name, avatar) {
        (Some(Some(new)), _) => state(
            K::NameChange,
            S::ChangedDisplayName {
                old: name,
                new: new.to_owned(),
            },
        ),
        (Some(None), _) => state(K::NameChange, S::RemovedDisplayName { name }),
        (None, Some(true)) => state(K::AvatarChange, S::ChangedAvatar { name }),
        (None, Some(false)) => state(K::AvatarChange, S::RemovedAvatar { name }),
        (None, None) => state(K::Other, S::NoChange),
    }
}

/// The one line that stands in for a call invitation.
pub(crate) fn call_started(sender: &str) -> StateContent {
    let name = sender.to_owned();
    state(StateKind::CallStarted, StateSentence::StartedCall { name })
}

/// The line for a call membership: `joined` is true when the member is in the
/// call now, false when they left it.
pub(crate) fn call_membership(sender: &str, joined: bool) -> StateContent {
    let name = sender.to_owned();
    if joined {
        state(StateKind::CallJoined, StateSentence::JoinedCall { name })
    } else {
        state(StateKind::CallEnded, StateSentence::EndedCall { name })
    }
}

pub(crate) fn call_membership_row(in_call: bool, was_in_call: Option<bool>) -> Option<bool> {
    match (in_call, was_in_call) {
        (true, Some(true)) | (false, Some(false)) => None,
        (in_call, _) => Some(in_call),
    }
}

/// `actor` is whoever sent the state event.
pub(crate) fn other_state(content: &AnyOtherStateEventContentChange, actor: &str) -> StateContent {
    use AnyOtherStateEventContentChange as C;
    use RoomChange as R;
    use StateKind as K;
    let (kind, change) = match content {
        C::RoomName(_) => (K::RoomName, R::Name),
        C::RoomTopic(_) => (K::RoomTopic, R::Topic),
        C::RoomAvatar(_) => (K::RoomAvatar, R::Avatar),
        C::RoomCreate(_) => (K::Other, R::Created),
        C::RoomEncryption(_) => (K::Other, R::Encrypted),
        C::RoomCanonicalAlias(_) => (K::Other, R::Address),
        C::RoomHistoryVisibility(_) => (K::Other, R::HistoryVisibility),
        C::RoomJoinRules(_) => (K::Other, R::JoinRules),
        C::RoomGuestAccess(_) => (K::Other, R::GuestAccess),
        C::RoomPowerLevels(_) => (K::Other, R::Permissions),
        C::RoomPinnedEvents(_) => (K::Other, R::PinnedMessages),
        C::RoomTombstone(_) => (K::Other, R::Upgraded),
        C::SpaceChild(_) | C::SpaceParent(_) => (K::Other, R::SpaceStructure),
        _ => (K::Other, R::Settings),
    };
    let name = actor.to_owned();
    state(kind, StateSentence::Room { name, change })
}

#[cfg(test)]
mod tests {
    use super::*;
    use matrix_sdk::ruma::events::StateEventContentChange;
    use matrix_sdk::ruma::events::room::name::RoomNameEventContent;

    fn plain(change: MembershipChange) -> String {
        membership(Some(change), "Ava", "Leo").to_plain()
    }

    #[test]
    fn membership_sentences_name_the_actor() {
        assert_eq!(plain(MembershipChange::Invited), "Ava invited Leo");
        assert_eq!(plain(MembershipChange::Kicked), "Ava kicked Leo");
        assert_eq!(plain(MembershipChange::Banned), "Ava banned Leo");
        assert_eq!(plain(MembershipChange::KickedAndBanned), "Ava banned Leo");
        assert_eq!(plain(MembershipChange::Unbanned), "Ava unbanned Leo");
        assert_eq!(plain(MembershipChange::Joined), "Leo joined the room");
        assert_eq!(
            plain(MembershipChange::InvitationAccepted),
            "Leo joined the room"
        );
        assert_eq!(plain(MembershipChange::Left), "Leo left the room");
        assert_eq!(
            plain(MembershipChange::InvitationRejected),
            "Leo rejected the invitation"
        );
        assert_eq!(
            plain(MembershipChange::InvitationRevoked),
            "Ava revoked Leo's invite"
        );
        assert_eq!(
            plain(MembershipChange::Knocked),
            "Leo asked to join the room"
        );
        assert_eq!(
            plain(MembershipChange::KnockAccepted),
            "Ava accepted Leo's join request"
        );
        assert_eq!(
            plain(MembershipChange::KnockDenied),
            "Ava rejected Leo's join request"
        );
        assert_eq!(
            plain(MembershipChange::KnockRetracted),
            "Leo took back their request to join"
        );
        assert_eq!(
            membership(None, "Ava", "Leo").to_plain(),
            "Membership event with no changes"
        );
    }

    #[test]
    fn membership_kinds_pick_the_icon() {
        let kind = |change| membership(Some(change), "Ava", "Leo").kind;
        assert_eq!(kind(MembershipChange::Joined), StateKind::Join);
        assert_eq!(kind(MembershipChange::Invited), StateKind::Invite);
        assert_eq!(kind(MembershipChange::Left), StateKind::Leave);
        assert_eq!(kind(MembershipChange::Kicked), StateKind::Kick);
        assert_eq!(kind(MembershipChange::Banned), StateKind::Ban);
    }

    #[test]
    fn names_are_spans_of_their_own() {
        let content = membership(Some(MembershipChange::Invited), "Ava", "Leo");
        assert_eq!(
            content.spans(),
            vec![
                StateSpan::Name("Ava".into()),
                StateSpan::Text(" invited ".into()),
                StateSpan::Name("Leo".into()),
            ]
        );
    }

    #[test]
    fn a_name_cannot_break_or_fake_the_split() {
        for name in ["{{target}}", "{{actor}} banned {{name}}", "}}{{", "a\u{0}b"] {
            let content = membership(Some(MembershipChange::Banned), name, "{{actor}}");
            assert_eq!(
                content.spans(),
                [
                    StateSpan::Name(name.into()),
                    StateSpan::Text(" banned ".into()),
                    StateSpan::Name("{{actor}}".into()),
                ]
            );
        }
    }

    #[test]
    fn the_translation_places_the_names() {
        let names = [("actor", "Ava"), ("target", "Leo")];
        assert_eq!(
            split("{{target}} wurde von {{ actor }} eingeladen", &names),
            [
                StateSpan::Name("Leo".into()),
                StateSpan::Text(" wurde von ".into()),
                StateSpan::Name("Ava".into()),
                StateSpan::Text(" eingeladen".into()),
            ]
        );
        assert_eq!(
            split("{{who}} {{", &names),
            [StateSpan::Text("{{who}} {{".into())]
        );
    }

    #[test]
    fn profile_change_sentences() {
        assert_eq!(
            profile_change("Leo", Some(Some("Leonardo")), None).to_plain(),
            "Leo changed display name to Leonardo"
        );
        assert_eq!(
            profile_change("Leo", Some(None), None).to_plain(),
            "Leo removed their display name"
        );
        assert_eq!(
            profile_change("Leo", None, Some(true)).to_plain(),
            "Leo changed their avatar"
        );
        assert_eq!(
            profile_change("Leo", None, Some(false)).to_plain(),
            "Leo removed their avatar"
        );
        assert_eq!(
            profile_change("Leo", Some(Some("L")), None).kind,
            StateKind::NameChange
        );
    }

    #[test]
    fn room_changes_do_not_repeat_the_value() {
        let content =
            AnyOtherStateEventContentChange::RoomName(StateEventContentChange::Original {
                content: RoomNameEventContent::new("Lounge".into()),
                prev_content: None,
            });
        let text = other_state(&content, "Ava");
        assert_eq!(text.to_plain(), "Ava changed room name");
        assert_eq!(text.kind, StateKind::RoomName);
    }

    #[test]
    fn call_membership_sentences() {
        let joined = call_membership("Ava", true);
        assert_eq!(joined.to_plain(), "Ava joined the call");
        assert_eq!(joined.kind, StateKind::CallJoined);
        assert_eq!(joined.spans()[0], StateSpan::Name("Ava".into()));
        let ended = call_membership("Ava", false);
        assert_eq!(ended.to_plain(), "Ava ended the call");
        assert_eq!(ended.kind, StateKind::CallEnded);
    }

    #[test]
    fn renewed_call_memberships_get_no_row() {
        assert_eq!(call_membership_row(true, None), Some(true));
        assert_eq!(call_membership_row(true, Some(false)), Some(true));
        assert_eq!(call_membership_row(false, Some(true)), Some(false));
        assert_eq!(call_membership_row(false, None), Some(false));
        assert_eq!(call_membership_row(true, Some(true)), None);
        assert_eq!(call_membership_row(false, Some(false)), None);
    }

    #[test]
    fn call_start_names_the_caller() {
        let content = call_started("Ava");
        assert_eq!(content.to_plain(), "Ava started a call");
        assert_eq!(content.kind, StateKind::CallStarted);
    }
}
