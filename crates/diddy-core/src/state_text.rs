//! Wording of state rows in the timeline ("Ava invited Leo", "Leo joined the
//! room"). The wording follows the previous client (`useMemberEventParser` and
//! the `room.timeline.*` strings). Names are kept apart from the text so the UI
//! can set them in bold and pick an icon from the kind.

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
    pub spans: Vec<StateSpan>,
}

impl StateContent {
    /// The sentence without any styling, for previews and copying.
    pub fn to_plain(&self) -> String {
        self.spans
            .iter()
            .map(|span| match span {
                StateSpan::Text(text) | StateSpan::Name(text) => text.as_str(),
            })
            .collect()
    }
}

/// Builds `[Name, Text, Name, ...]` from alternating parts.
enum Part<'a> {
    T(&'a str),
    N(&'a str),
}

fn state(kind: StateKind, parts: &[Part<'_>]) -> StateContent {
    StateContent {
        kind,
        spans: parts
            .iter()
            .map(|part| match part {
                Part::T(text) => StateSpan::Text((*text).to_owned()),
                Part::N(name) => StateSpan::Name((*name).to_owned()),
            })
            .collect(),
    }
}

/// `actor` sent the `m.room.member` event, `target` is the member it is about.
pub(crate) fn membership(
    change: Option<MembershipChange>,
    actor: &str,
    target: &str,
) -> StateContent {
    use MembershipChange::*;
    use Part::{N, T};
    use StateKind as K;
    match change {
        Some(Joined | InvitationAccepted) => state(K::Join, &[N(target), T(" joined the room")]),
        Some(Left) => state(K::Leave, &[N(target), T(" left the room")]),
        Some(Banned | KickedAndBanned) => state(K::Ban, &[N(actor), T(" banned "), N(target)]),
        Some(Unbanned) => state(K::Unban, &[N(actor), T(" unbanned "), N(target)]),
        Some(Kicked) => state(K::Kick, &[N(actor), T(" kicked "), N(target)]),
        Some(Invited) => state(K::Invite, &[N(actor), T(" invited "), N(target)]),
        Some(InvitationRejected) => state(
            K::InviteRejected,
            &[N(target), T(" rejected the invitation")],
        ),
        Some(InvitationRevoked) => state(
            K::InviteRejected,
            &[N(actor), T(" revoked "), N(target), T("'s invite")],
        ),
        Some(Knocked) => state(K::Knock, &[N(target), T(" request to join room")]),
        Some(KnockAccepted) => state(
            K::Invite,
            &[N(actor), T(" accepted "), N(target), T("'s join request")],
        ),
        Some(KnockRetracted) => state(
            K::InviteRejected,
            &[N(target), T(" revoked joined request")],
        ),
        Some(KnockDenied) => state(
            K::InviteRejected,
            &[N(actor), T(" rejected "), N(target), T("'s join request")],
        ),
        Some(None | Error | NotImplemented) | Option::None => {
            state(K::Other, &[T("Membership event with no changes")])
        }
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
    use Part::{N, T};
    use StateKind as K;
    match (new_name, avatar) {
        (Some(Some(new)), _) => state(
            K::NameChange,
            &[N(old_name), T(" changed display name to "), N(new)],
        ),
        (Some(None), _) => state(
            K::NameChange,
            &[N(old_name), T(" removed their display name")],
        ),
        (None, Some(true)) => state(K::AvatarChange, &[N(old_name), T(" changed their avatar")]),
        (None, Some(false)) => state(K::AvatarChange, &[N(old_name), T(" removed their avatar")]),
        (None, None) => state(K::Other, &[T("Membership event with no changes")]),
    }
}

/// The one line that stands in for a call invitation.
pub(crate) fn call_started(sender: &str) -> StateContent {
    state(
        StateKind::CallStarted,
        &[Part::N(sender), Part::T(" started a call")],
    )
}

/// The line for a call membership: `joined` is true when the member is in the
/// call now, false when they left it.
pub(crate) fn call_membership(sender: &str, joined: bool) -> StateContent {
    if joined {
        state(
            StateKind::CallJoined,
            &[Part::N(sender), Part::T(" joined the call")],
        )
    } else {
        state(
            StateKind::CallEnded,
            &[Part::N(sender), Part::T(" ended the call")],
        )
    }
}

/// Whether a call membership gets a row, and which one: `Some(true)` for
/// "joined the call", `Some(false)` for "ended the call". `in_call` is whether
/// the event puts the member in a call, `was_in_call` the same for the content
/// it replaces, if the server sent it. As in the previous client, a membership
/// that is only renewed shows nothing; neither does one that stays empty.
pub(crate) fn call_membership_row(in_call: bool, was_in_call: Option<bool>) -> Option<bool> {
    match (in_call, was_in_call) {
        (true, Some(true)) | (false, Some(false)) => None,
        (in_call, _) => Some(in_call),
    }
}

/// `actor` is whoever sent the state event.
pub(crate) fn other_state(content: &AnyOtherStateEventContentChange, actor: &str) -> StateContent {
    use AnyOtherStateEventContentChange as C;
    use Part::{N, T};
    use StateKind as K;
    let said = |kind, text: &str| state(kind, &[N(actor), T(text)]);
    match content {
        C::RoomName(_) => said(K::RoomName, " changed room name"),
        C::RoomTopic(_) => said(K::RoomTopic, " changed room topic"),
        C::RoomAvatar(_) => said(K::RoomAvatar, " changed room avatar"),
        C::RoomCreate(_) => said(K::Other, " created the room"),
        C::RoomEncryption(_) => said(K::Other, " turned on end-to-end encryption"),
        C::RoomCanonicalAlias(_) => said(K::Other, " changed the room address"),
        C::RoomHistoryVisibility(_) => said(K::Other, " changed who can read the history"),
        C::RoomJoinRules(_) => said(K::Other, " changed who can join the room"),
        C::RoomGuestAccess(_) => said(K::Other, " changed guest access"),
        C::RoomPowerLevels(_) => said(K::Other, " changed the permissions"),
        C::RoomPinnedEvents(_) => said(K::Other, " changed the pinned messages"),
        C::RoomTombstone(_) => said(K::Other, " upgraded this room"),
        C::SpaceChild(_) | C::SpaceParent(_) => said(K::Other, " changed the space structure"),
        _ => said(K::Other, " updated the room settings"),
    }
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
        assert_eq!(plain(MembershipChange::Knocked), "Leo request to join room");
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
            "Leo revoked joined request"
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
            content.spans,
            vec![
                StateSpan::Name("Ava".into()),
                StateSpan::Text(" invited ".into()),
                StateSpan::Name("Leo".into()),
            ]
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
        assert_eq!(joined.spans[0], StateSpan::Name("Ava".into()));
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
