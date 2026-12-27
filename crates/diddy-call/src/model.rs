//! Turns what `diddy-rtc` reports (roster, status, speakers) into the
//! plain data the UI renders.
//!
//! Everything here is pure, so it is unit tested without a media stack. The
//! session already merges Matrix membership with live media state; this module
//! only adds who is speaking, our own local flags and wording for the UI.

use std::collections::{BTreeSet, HashMap, HashSet};
use web_time::{Duration, Instant};

use diddy_rtc::media::StreamKind;
use diddy_rtc::port::{Denied, Failure};
use diddy_rtc::view::{
    CallStatus as RtcStatus, EndReason, KeyRefusal, Participant, Undecryptable,
};

use crate::failure::{CallBlock, CallFailure, CallNotice};
use crate::reactions::Reactions;
use crate::view::{
    CallEndReason, CallParticipant, CallSessionView, CallStatus, KeyProblem, SystemSoundState,
    VideoStream,
};

/// State that lives here, not in the session.
#[derive(Clone, Debug, Default)]
pub struct LocalFlags {
    pub muted: bool,
    pub deafened: bool,
}

/// Which of our own video pipelines are running right now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capturing {
    pub camera: bool,
    pub screen: bool,
}

/// Whether our camera or screen counts as on: the roster must list the stream
/// and the capture behind it must be running. The roster alone can be stale (it
/// kept a stopped screen share lit for the rest of a call), and the capture
/// alone is ahead of the roster while a stream is still being published.
pub fn own_media_on(in_roster: bool, capturing: bool) -> bool {
    in_roster && capturing
}

/// Maps the session's status to the phases the UI shows.
pub fn status(status: &RtcStatus) -> CallStatus {
    match status {
        RtcStatus::Connecting => CallStatus::Connecting,
        // Our media may already be up, but until the callee picks up the call
        // is only ringing.
        RtcStatus::Ringing => CallStatus::Ringing,
        RtcStatus::Connected => CallStatus::Connected,
        RtcStatus::Reconnecting => CallStatus::Reconnecting,
        RtcStatus::Ended(reason) => CallStatus::Ended(end_reason(*reason)),
    }
}

/// Why a call ended, as the UI tells the reasons apart.
pub fn end_reason(end: EndReason) -> CallEndReason {
    match end {
        // Never shown: a call the user leaves reports no session at all.
        EndReason::Left => CallEndReason::Over,
        EndReason::Declined => CallEndReason::Declined,
        EndReason::Unanswered => CallEndReason::Unanswered,
        EndReason::RingNotSent => CallEndReason::NotStarted,
        EndReason::OthersLeft => CallEndReason::EverybodyLeft,
        EndReason::SlotClosed => CallEndReason::Closed,
        EndReason::ConnectionLost => CallEndReason::ConnectionLost,
        EndReason::Refused | EndReason::NotAllowed | EndReason::MayNotStart => {
            CallEndReason::Refused
        }
        EndReason::Unreachable => CallEndReason::Unreachable,
        EndReason::Unsupported | EndReason::NoMediaServer => CallEndReason::Unsupported,
    }
}

/// What to tell the user when a call could not be joined for this reason.
pub fn join_failure(end: EndReason) -> CallFailure {
    let why = match end {
        EndReason::NoMediaServer | EndReason::Unsupported => return CallFailure::NoCallService,
        EndReason::MayNotStart => return CallFailure::Denied(CallBlock::Start),
        EndReason::NotAllowed => return CallFailure::Denied(CallBlock::Join),
        EndReason::Left => return CallFailure::CallEnded,
        EndReason::Unreachable | EndReason::ConnectionLost => {
            "the media server could not be reached"
        }
        EndReason::Refused => "the media server turned us away",
        EndReason::Declined => "it was declined",
        EndReason::Unanswered => "nobody answered",
        EndReason::RingNotSent => "the other side could not be called",
        EndReason::OthersLeft => "everybody has left",
        EndReason::SlotClosed => "it was closed",
    };
    CallFailure::JoinFailed(why.to_owned())
}

fn stream(participant: &Participant, kind: StreamKind) -> Option<bool> {
    participant
        .streams
        .iter()
        .find(|stream| stream.kind == kind)
        .map(|stream| stream.muted)
}

/// One roster row. `speaking` comes from the active-speaker events.
pub fn participant(participant: &Participant, speaking: bool) -> CallParticipant {
    let mic = stream(participant, StreamKind::Microphone);
    // A muted microphone and one that was never published look the same to
    // the user; a muted track is also not speaking.
    let mic_muted = mic.is_none_or(|muted| muted);
    CallParticipant {
        member_id: participant.member_id.clone(),
        user_id: participant.user_id.clone(),
        device_id: participant.device_id.clone(),
        is_local: participant.is_local,
        connected: participant.connected,
        speaking: speaking && !mic_muted,
        mic_muted,
        camera_on: stream(participant, StreamKind::Camera) == Some(false),
        screen_sharing: stream(participant, StreamKind::ScreenShare) == Some(false),
        hand_raised: participant.hand_raised_at_ms.is_some(),
        reaction: None,
        key_problem: None,
    }
}

/// Why we cannot hear or see `participant` in an encrypted call, if we
/// cannot. `keyed`: a key of theirs was taken; `refused`: why the last key
/// for them was turned down; `verified_only`: calls only exchange keys with
/// verified devices (Settings → Calls).
///
/// A refusal only counts while no key of theirs works: anybody can send a key
/// that claims to be for somebody else, and it must not mark a member whose
/// own key arrived.
pub fn key_problem(
    participant: &Participant,
    keyed: bool,
    refused: Option<&KeyRefusal>,
    verified_only: bool,
) -> Option<KeyProblem> {
    if participant.is_local || keyed && participant.undecryptable.is_none() {
        return None;
    }
    if let Some(reason) = refused {
        return Some(match reason {
            KeyRefusal::NotTrusted if verified_only => KeyProblem::NotVerified,
            KeyRefusal::NotTrusted => KeyProblem::NotTrusted,
            _ => KeyProblem::Refused,
        });
    }
    // No key yet and none refused: still within the time a key takes to
    // arrive, until the SDK reports that their media does not decrypt.
    Some(match participant.undecryptable.as_ref()? {
        Undecryptable::Cleartext => KeyProblem::NotEncrypted,
        Undecryptable::MissingKey | Undecryptable::BadKey => KeyProblem::Undecryptable,
    })
}

/// What to tell the user up front about call keys: with only verified devices
/// allowed, nobody can take our key while this device is not verified.
/// `own_device_verified` is `None` while the client does not know yet.
pub fn key_trust_notice(
    verified_only: bool,
    own_device_verified: Option<bool>,
) -> Option<CallNotice> {
    (verified_only && own_device_verified == Some(false)).then_some(CallNotice::UnverifiedDevice)
}

/// Whether to hint that this device is not verified although the call works:
/// it takes keys from unverified devices, but people who only accept verified
/// ones cannot hear or see us. With only verified devices allowed,
/// [`key_trust_notice`] says more.
pub fn unverified_device_hint(
    encrypted: bool,
    verified_only: bool,
    own_device_verified: Option<bool>,
) -> bool {
    encrypted && !verified_only && own_device_verified == Some(false)
}

/// The roster ordered for display: us first, then by user ID so tiles do not
/// jump around while people speak.
pub fn roster(participants: &[Participant], speaking: &HashSet<String>) -> Vec<CallParticipant> {
    let mut rows: Vec<CallParticipant> = participants
        .iter()
        .map(|p| participant(p, speaking.contains(&p.member_id)))
        .collect();
    rows.sort_by(|a, b| {
        b.is_local
            .cmp(&a.is_local)
            .then_with(|| a.user_id.cmp(&b.user_id))
            .then_with(|| a.member_id.cmp(&b.member_id))
    });
    rows
}

/// How long somebody else may be in the call without a media connection
/// before the roster stops showing them (#38). A client that crashed without a
/// dead man's switch (a homeserver without MSC4140's delayed sticky send, or a
/// client that does not arm one) keeps its membership for the five minutes of
/// its lifetime; its media connection is gone well before this.
pub const GONE_AFTER: Duration = Duration::from_secs(30);

/// Since when each remote member has had no media connection while ours
/// works, so those gone longer than [`GONE_AFTER`] can be left out.
#[derive(Clone, Debug, Default)]
pub struct Lingering {
    since: HashMap<String, Instant>,
}

impl Lingering {
    /// Notes who is without a connection now. While we are not connected
    /// ourselves nobody is counted, since then everybody looks gone.
    pub fn update(&mut self, participants: &[Participant], we_are_connected: bool, now: Instant) {
        if !we_are_connected {
            self.since.clear();
            return;
        }
        let missing: HashSet<&str> = participants
            .iter()
            .filter(|p| !p.is_local && !p.connected)
            .map(|p| p.member_id.as_str())
            .collect();
        self.since
            .retain(|member, _| missing.contains(member.as_str()));
        for member in missing {
            self.since.entry(member.to_owned()).or_insert(now);
        }
    }

    /// The members to leave out of the roster.
    pub fn gone(&self, now: Instant) -> HashSet<String> {
        self.since
            .iter()
            .filter(|(_, since)| now.saturating_duration_since(**since) >= GONE_AFTER)
            .map(|(member, _)| member.clone())
            .collect()
    }

    /// When the next member counts as gone, to show the roster again then.
    pub fn next_change(&self, now: Instant) -> Option<Instant> {
        self.since
            .values()
            .map(|since| *since + GONE_AFTER)
            .filter(|at| *at > now)
            .min()
    }
}

/// The members whose sound or pictures reach us. `None` while our own connection is down: then
/// nobody's do, which says nothing about them.
pub fn sending(participants: &[Participant], we_are_connected: bool) -> Option<BTreeSet<String>> {
    we_are_connected.then(|| {
        participants
            .iter()
            .filter(|p| !p.is_local && !p.streams.is_empty())
            .map(|p| p.member_id.clone())
            .collect()
    })
}

/// Everything the UI shows about our call.
pub struct SessionInputs<'a> {
    pub room_id: &'a str,
    pub status: &'a RtcStatus,
    pub local: &'a LocalFlags,
    pub capturing: Capturing,
    pub participants: &'a [Participant],
    pub speaking: &'a HashSet<String>,
    pub video: Vec<VideoStream>,
    pub encrypted: bool,
    /// The members a key of whom was taken.
    pub keyed: &'a HashSet<String>,
    /// Why the last key for each member was refused, while it stands.
    pub refused: &'a HashMap<String, KeyRefusal>,
    /// Calls only exchange keys with verified devices.
    pub verified_only: bool,
    /// The emoji on the tiles.
    pub reactions: &'a Reactions,
}

pub fn session_view(inputs: SessionInputs<'_>) -> CallSessionView {
    let mut participants = roster(inputs.participants, inputs.speaking);
    for row in &mut participants {
        row.reaction = inputs.reactions.of(&row.member_id).map(str::to_owned);
    }
    if inputs.encrypted {
        for row in &mut participants {
            if let Some(member) = inputs
                .participants
                .iter()
                .find(|p| p.member_id == row.member_id)
            {
                row.key_problem = key_problem(
                    member,
                    inputs.keyed.contains(&row.member_id),
                    inputs.refused.get(&row.member_id),
                    inputs.verified_only,
                );
            }
        }
    }
    if let Some(ours) = participants.iter_mut().find(|p| p.is_local) {
        ours.camera_on = own_media_on(ours.camera_on, inputs.capturing.camera);
        ours.screen_sharing = own_media_on(ours.screen_sharing, inputs.capturing.screen);
    }
    let ours = participants.iter().find(|p| p.is_local);
    CallSessionView {
        room_id: inputs.room_id.to_owned(),
        direct: false,
        status: status(inputs.status),
        muted: inputs.local.muted,
        deafened: inputs.local.deafened,
        camera_on: ours.is_some_and(|p| p.camera_on),
        screen_sharing: ours.is_some_and(|p| p.screen_sharing),
        system_sound: SystemSoundState::Off,
        watching: HashSet::new(),
        encrypted: inputs.encrypted,
        participants,
        video: inputs.video,
        notice: None,
        mic_problem: None,
        missing_keys: 0,
        unverified_device: false,
        ping_ms: None,
    }
}

/// How many of the others we cannot hear or see for want of their key: it has
/// not arrived, or what they send does not decrypt with it.
pub fn missing_keys(participants: &[Participant], keyed: &HashSet<String>) -> usize {
    participants
        .iter()
        .filter(|p| !p.is_local && (!keyed.contains(&p.member_id) || p.undecryptable.is_some()))
        .count()
}

/// Keeps `keyed` in step with what the media layer says about their frames.
///
/// That a key was taken is not enough: those that came while the call was still
/// being joined were reported before anybody listened. Frames that decrypt prove
/// a key works; any `problem` takes it back, so a later missing or wrong key
/// shows again.
pub fn note_frame_encryption(
    keyed: &mut HashSet<String>,
    member_id: &str,
    problem: Option<Undecryptable>,
) {
    if problem.is_some() {
        keyed.remove(member_id);
    } else {
        keyed.insert(member_id.to_owned());
    }
}

/// What to tell the user when raising (`raised`) or lowering our hand failed.
pub fn hand_failure(raised: bool, why: &Denied) -> CallFailure {
    match why {
        Denied::NotInCall if raised => CallFailure::HandBeforeJoining,
        Denied::NotInCall => CallFailure::CallEnded,
        Denied::Failed(Failure::Forbidden(_)) => CallFailure::HandsDisabled,
        Denied::Failed(why) if raised => CallFailure::RaiseHand(why.to_string()),
        Denied::Failed(why) => CallFailure::LowerHand(why.to_string()),
        // Only said of reactions.
        Denied::TooSoon => CallFailure::NotConnected,
    }
}

#[cfg(test)]
mod tests {
    use diddy_rtc::view::Stream;

    use super::*;

    fn member(
        id: &str,
        user: &str,
        local: bool,
        streams: &[(StreamKind, bool)],
    ) -> Participant {
        Participant {
            member_id: id.to_owned(),
            user_id: user.to_owned(),
            device_id: Some("DEV".to_owned()),
            is_local: local,
            connected: true,
            undecryptable: None,
            streams: streams
                .iter()
                .map(|&(kind, muted)| Stream { kind, muted })
                .collect(),
            hand_raised_at_ms: None,
        }
    }

    #[test]
    fn muted_or_missing_microphone_shows_muted_and_never_speaking() {
        let silent = member("a", "@a:x", false, &[]);
        assert!(participant(&silent, true).mic_muted);
        assert!(!participant(&silent, true).speaking);

        let muted = member("b", "@b:x", false, &[(StreamKind::Microphone, true)]);
        let row = participant(&muted, true);
        assert!(row.mic_muted && !row.speaking);

        let live = member("c", "@c:x", false, &[(StreamKind::Microphone, false)]);
        let row = participant(&live, true);
        assert!(!row.mic_muted && row.speaking);
        assert!(!participant(&live, false).speaking);
    }

    #[test]
    fn video_flags_follow_published_unmuted_streams() {
        let sharing = member(
            "a",
            "@a:x",
            false,
            &[
                (StreamKind::Camera, true),
                (StreamKind::ScreenShare, false),
            ],
        );
        let row = participant(&sharing, false);
        assert!(!row.camera_on, "a muted camera is off");
        assert!(row.screen_sharing);
    }

    #[test]
    fn unreachable_members_stay_listed_but_not_connected() {
        let mut gone = member("a", "@a:x", false, &[]);
        gone.connected = false;
        assert!(!participant(&gone, false).connected);
    }

    #[test]
    fn members_without_a_connection_are_gone_after_the_grace_period() {
        let with = |id: &str, local: bool, connected: bool| {
            let mut row = member(id, &format!("@{id}:x"), local, &[]);
            row.connected = connected;
            row
        };
        let roster = |a: bool| {
            [
                with("me", true, false),
                with("a", false, a),
                with("b", false, true),
            ]
        };
        let start = Instant::now();
        let mut lingering = Lingering::default();
        lingering.update(&roster(false), true, start);
        assert!(lingering.gone(start).is_empty());
        assert_eq!(lingering.next_change(start), Some(start + GONE_AFTER));

        // A later update keeps the first moment it went missing.
        let later = start + Duration::from_secs(20);
        lingering.update(&roster(false), true, later);
        let after = start + GONE_AFTER;
        assert_eq!(lingering.gone(after), HashSet::from(["a".to_owned()]));
        assert_eq!(lingering.next_change(after), None);

        // Back on the media server, it shows again.
        lingering.update(&roster(true), true, after);
        assert!(lingering.gone(after).is_empty());

        // While our own connection is down nobody is counted as gone.
        lingering.update(&roster(false), false, after);
        assert!(lingering.gone(after + GONE_AFTER).is_empty());
        assert_eq!(lingering.next_change(after), None);
    }

    #[test]
    fn only_media_that_reaches_us_counts_as_sending() {
        let others = [
            member("0", "@me:x", true, &[(StreamKind::Microphone, false)]),
            member("1", "@amy:x", false, &[(StreamKind::Microphone, true)]),
            member("2", "@zed:x", false, &[]),
        ];
        assert_eq!(sending(&others, true), Some(BTreeSet::from(["1".into()])));
        assert_eq!(sending(&others, false), None);
    }

    #[test]
    fn roster_puts_us_first_then_sorts_stably() {
        let others = [
            member("2", "@zed:x", false, &[]),
            member("1", "@amy:x", false, &[]),
            member("0", "@me:x", true, &[]),
        ];
        let rows = roster(&others, &HashSet::new());
        let ids: Vec<_> = rows.iter().map(|r| r.member_id.as_str()).collect();
        assert_eq!(ids, ["0", "1", "2"]);
    }

    #[test]
    fn a_broken_call_is_told_apart_from_one_that_is_over() {
        for over in [
            EndReason::Left,
            EndReason::OthersLeft,
            EndReason::Declined,
            EndReason::Unanswered,
            EndReason::SlotClosed,
        ] {
            assert!(!end_reason(over).is_failure(), "{over:?}");
        }
        for broken in [EndReason::RingNotSent, EndReason::ConnectionLost] {
            assert!(end_reason(broken).is_failure(), "{broken:?}");
        }
        assert_eq!(
            status(&RtcStatus::Ended(EndReason::ConnectionLost)),
            CallStatus::Ended(CallEndReason::ConnectionLost)
        );
    }

    #[test]
    fn a_join_that_failed_says_what_can_be_done_about_it() {
        let failure = join_failure(EndReason::NoMediaServer);
        assert_eq!(failure, CallFailure::NoCallService);
        let failure = join_failure(EndReason::MayNotStart);
        assert_eq!(failure, CallFailure::Denied(CallBlock::Start));
        assert_eq!(
            join_failure(EndReason::Unreachable).to_string(),
            "Could not join the call: the media server could not be reached"
        );
    }

    #[test]
    fn decrypting_frames_count_as_a_key_and_failures_take_it_back() {
        let call = [
            member("me", "@me:x", true, &[]),
            member("a", "@a:x", false, &[]),
        ];
        let mut keyed = HashSet::new();
        assert_eq!(missing_keys(&call, &keyed), 1);
        note_frame_encryption(&mut keyed, "a", None);
        assert_eq!(
            missing_keys(&call, &keyed),
            0,
            "a replayed key emits no event"
        );
        for failure in [Undecryptable::MissingKey, Undecryptable::BadKey] {
            note_frame_encryption(&mut keyed, "a", None);
            note_frame_encryption(&mut keyed, "a", Some(failure));
            assert_eq!(missing_keys(&call, &keyed), 1, "{failure:?}");
        }
        note_frame_encryption(&mut keyed, "a", None);
        assert_eq!(missing_keys(&call, &keyed), 0, "works again");
    }

    #[test]
    fn a_key_is_missing_until_it_arrives_and_works() {
        let mut broken = member("c", "@c:x", false, &[]);
        broken.undecryptable = Some(Undecryptable::BadKey);
        let call = [
            member("me", "@me:x", true, &[]),
            member("a", "@a:x", false, &[]),
            member("b", "@b:x", false, &[]),
            broken,
        ];
        // Nobody's key yet; our own is never missing.
        assert_eq!(missing_keys(&call, &HashSet::new()), 3);
        let keyed = HashSet::from(["a".to_owned(), "c".to_owned()]);
        assert_eq!(missing_keys(&call, &keyed), 2, "b, and c's does not work");
        let keyed = HashSet::from(["a".to_owned(), "b".to_owned()]);
        assert_eq!(missing_keys(&call[..3], &keyed), 0);
    }

    #[test]
    fn a_refused_key_says_why_and_a_late_one_says_nothing_yet() {
        let them = member("b", "@b:x", false, &[]);
        let not_confirmed = KeyRefusal::NotTrusted;
        let mismatch = KeyRefusal::NotTheirs;

        // Within the time a key takes: nothing to say.
        assert_eq!(key_problem(&them, false, None, false), None);
        // Refused for trust: which setting refused it decides the wording.
        assert_eq!(
            key_problem(&them, false, Some(&not_confirmed), true),
            Some(KeyProblem::NotVerified)
        );
        assert_eq!(
            key_problem(&them, false, Some(&not_confirmed), false),
            Some(KeyProblem::NotTrusted)
        );
        assert_eq!(
            key_problem(&them, false, Some(&mismatch), false),
            Some(KeyProblem::Refused)
        );
        assert_eq!(
            key_problem(&them, false, Some(&KeyRefusal::Cleartext), true),
            Some(KeyProblem::Refused)
        );
        // A key of theirs works: a refused one claiming to be theirs is
        // somebody else's problem.
        assert_eq!(key_problem(&them, true, Some(&not_confirmed), true), None);

        let mut late = them.clone();
        late.undecryptable = Some(Undecryptable::MissingKey);
        assert_eq!(
            key_problem(&late, false, None, false),
            Some(KeyProblem::Undecryptable)
        );
        // Keyed, but what they send does not decrypt.
        late.undecryptable = Some(Undecryptable::BadKey);
        assert_eq!(
            key_problem(&late, true, Some(&not_confirmed), false),
            Some(KeyProblem::NotTrusted)
        );
        late.undecryptable = Some(Undecryptable::Cleartext);
        assert_eq!(
            key_problem(&late, true, None, false),
            Some(KeyProblem::NotEncrypted)
        );

        // Never about ourselves.
        let mut ours = member("me", "@me:x", true, &[]);
        ours.undecryptable = Some(Undecryptable::MissingKey);
        assert_eq!(key_problem(&ours, false, Some(&not_confirmed), true), None);
    }

    #[test]
    fn the_rows_of_an_encrypted_call_carry_their_key_problems() {
        let call = [
            member("me", "@me:x", true, &[]),
            member("b", "@b:x", false, &[]),
        ];
        let refused = HashMap::from([("b".to_owned(), KeyRefusal::NotTrusted)]);
        let (local, none) = (LocalFlags::default(), HashSet::new());
        let status = RtcStatus::Connecting;
        let quiet = Reactions::default();
        let inputs = |encrypted| SessionInputs {
            room_id: "!r:x",
            status: &status,
            local: &local,
            capturing: Capturing::default(),
            participants: &call,
            speaking: &none,
            video: Vec::new(),
            encrypted,
            keyed: &none,
            refused: &refused,
            verified_only: true,
            reactions: &quiet,
        };
        let view = session_view(inputs(true));
        let problems: Vec<_> = view.participants.iter().map(|p| p.key_problem).collect();
        assert_eq!(problems, [None, Some(KeyProblem::NotVerified)]);
        // An unencrypted call has no keys to miss.
        let view = session_view(inputs(false));
        assert!(view.participants.iter().all(|p| p.key_problem.is_none()));
    }

    #[test]
    fn an_unverified_device_is_told_up_front_when_only_verified_ones_get_keys() {
        assert!(key_trust_notice(true, Some(false)).is_some());
        assert_eq!(key_trust_notice(true, Some(true)), None);
        // Not known yet: no alarm that may be false.
        assert_eq!(key_trust_notice(true, None), None);
        assert_eq!(key_trust_notice(false, Some(false)), None);
    }

    #[test]
    fn an_unverified_device_is_hinted_at_when_the_call_works_anyway() {
        assert!(unverified_device_hint(true, false, Some(false)));
        // The strict mode has its own, louder notice.
        assert!(!unverified_device_hint(true, true, Some(false)));
        assert!(!unverified_device_hint(true, false, Some(true)));
        assert!(!unverified_device_hint(true, false, None));
        // No keys in an unencrypted call.
        assert!(!unverified_device_hint(false, false, Some(false)));
    }

    #[test]
    fn session_view_reports_our_own_flags() {
        let ours = member(
            "me",
            "@me:x",
            true,
            &[
                (StreamKind::Microphone, false),
                (StreamKind::ScreenShare, false),
            ],
        );
        let view = session_view(SessionInputs {
            room_id: "!r:x",
            status: &RtcStatus::Connecting,
            local: &LocalFlags {
                muted: true,
                deafened: false,
            },
            capturing: Capturing {
                camera: false,
                screen: true,
            },
            participants: &[ours],
            speaking: &HashSet::new(),
            video: Vec::new(),
            encrypted: true,
            keyed: &HashSet::new(),
            refused: &HashMap::new(),
            verified_only: false,
            reactions: &Reactions::default(),
        });
        assert!(view.muted && view.screen_sharing && !view.camera_on && view.encrypted);
        assert_eq!(view.participants.len(), 1);
    }

    #[test]
    fn a_stale_roster_cannot_keep_our_stopped_share_lit() {
        let ours = member(
            "me",
            "@me:x",
            true,
            &[
                (StreamKind::Camera, false),
                (StreamKind::ScreenShare, false),
            ],
        );
        let view = session_view(SessionInputs {
            room_id: "!r:x",
            status: &RtcStatus::Connecting,
            local: &LocalFlags::default(),
            capturing: Capturing::default(),
            participants: &[ours],
            speaking: &HashSet::new(),
            video: Vec::new(),
            encrypted: true,
            keyed: &HashSet::new(),
            refused: &HashMap::new(),
            verified_only: false,
            reactions: &Reactions::default(),
        });
        assert!(!view.screen_sharing && !view.camera_on);
        let row = view.participants.first().expect("our row");
        assert!(!row.screen_sharing && !row.camera_on);
    }

    #[test]
    fn our_media_is_on_only_when_roster_and_capture_agree() {
        assert!(own_media_on(true, true));
        assert!(!own_media_on(true, false), "stale roster entry");
        assert!(!own_media_on(false, true), "still being published");
        assert!(!own_media_on(false, false));
    }

    #[test]
    fn other_members_rows_follow_the_roster_alone() {
        let theirs = member(
            "them",
            "@them:x",
            false,
            &[(StreamKind::ScreenShare, false)],
        );
        let view = session_view(SessionInputs {
            room_id: "!r:x",
            status: &RtcStatus::Connecting,
            local: &LocalFlags::default(),
            capturing: Capturing::default(),
            participants: &[theirs],
            speaking: &HashSet::new(),
            video: Vec::new(),
            encrypted: true,
            keyed: &HashSet::new(),
            refused: &HashMap::new(),
            verified_only: false,
            reactions: &Reactions::default(),
        });
        assert!(view.participants.first().expect("a row").screen_sharing);
    }

    #[test]
    fn a_reaction_is_on_its_members_row() {
        let call = [
            member("me", "@me:x", true, &[]),
            member("b", "@b:x", false, &[]),
        ];
        let mut reactions = Reactions::default();
        reactions.receive("b", "\u{1f44f}", Instant::now());
        // Somebody who is not on the roster gets no row.
        reactions.receive("stranger", "\u{1f389}", Instant::now());
        let view = session_view(SessionInputs {
            room_id: "!r:x",
            status: &RtcStatus::Connecting,
            local: &LocalFlags::default(),
            capturing: Capturing::default(),
            participants: &call,
            speaking: &HashSet::new(),
            video: Vec::new(),
            encrypted: false,
            keyed: &HashSet::new(),
            refused: &HashMap::new(),
            verified_only: false,
            reactions: &reactions,
        });
        let shown: Vec<_> = view
            .participants
            .iter()
            .map(|p| p.reaction.as_deref())
            .collect();
        assert_eq!(shown, [None, Some("\u{1f44f}")]);
    }

    #[test]
    fn hand_failures_are_worded_for_the_user() {
        assert_eq!(
            hand_failure(true, &Denied::NotInCall),
            CallFailure::HandBeforeJoining
        );
        let forbidden = Denied::Failed(Failure::Forbidden("no".to_owned()));
        assert_eq!(
            hand_failure(false, &forbidden).to_string(),
            "Raised hands are turned off in this call."
        );
        let failed = Denied::Failed(Failure::Unreachable("no answer".to_owned()));
        assert_eq!(
            hand_failure(true, &failed).to_string(),
            "Could not raise your hand: no answer"
        );
    }
}
