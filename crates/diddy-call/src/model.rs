//! Turns what the MatrixRTC SDK reports (roster, status, speakers) into the
//! plain data the UI renders.
//!
//! Everything here is pure, so it is unit tested without a media stack. The
//! SDK already merges Matrix membership with live media state; this module
//! only adds who is speaking, our own local flags and wording for the UI.

use std::collections::HashSet;

use matrix_rtc_call::{
    CallEnd, CallKind, CallStatus as RtcStatus, ConnectionLossReason, GroupNotify, RingConfig,
};
use matrix_rtc_call_sdk::Participant;
use matrix_rtc_transport::{ConnectionState, MediaConstraints, MediaStreamKind, VideoDetail};

use crate::view::{
    CALL_DECLINED, CONNECTION_LOST, CallParticipant, CallSessionView, CallStatus, SystemSoundState,
    VideoStream,
};

/// State that lives in the adapter, not in the SDK.
#[derive(Clone, Debug, Default)]
pub struct LocalFlags {
    pub muted: bool,
    pub deafened: bool,
}

/// What we ask of every remote video stream. The SDK starts each one paused
/// and only the host's constraints start it, so without this a screen share or
/// camera stays at its first, blank frame.
pub fn remote_video_constraints() -> MediaConstraints {
    MediaConstraints {
        enabled: true,
        visible: true,
        detail: VideoDetail::Auto,
    }
}

/// What a join asks the SDK to tell the room: starting a call rings the other
/// person in a one-to-one chat and notifies everybody elsewhere, both with the
/// SDK's default lifetime. Joining a call says nothing.
pub fn call_kind(direct: bool, announce: bool) -> CallKind {
    if direct {
        CallKind::Direct {
            ring: announce.then(RingConfig::default),
        }
    } else {
        CallKind::Group {
            notify: announce.then(GroupNotify::default),
        }
    }
}

/// Maps the SDK's call status to the phases the UI shows.
pub fn status(status: &RtcStatus) -> CallStatus {
    match status {
        RtcStatus::Connecting => CallStatus::Connecting,
        // Our media may already be up, but until the callee picks up the call
        // is only ringing; the SDK says so whatever our own media is doing.
        RtcStatus::Calling { .. } => CallStatus::Ringing,
        RtcStatus::Connected { degraded, .. } => {
            if *degraded {
                CallStatus::Reconnecting
            } else {
                CallStatus::Connected
            }
        }
        RtcStatus::Ended { reason } => CallStatus::Ended(end_reason(reason)),
    }
}

/// A message for calls that did not end by the user leaving.
pub fn end_reason(end: &CallEnd) -> Option<String> {
    let text = match end {
        CallEnd::Left => return None,
        CallEnd::Declined => CALL_DECLINED,
        CallEnd::Unanswered => "Nobody answered.",
        CallEnd::RingNotSent => "The call could not be started.",
        CallEnd::OthersLeft | CallEnd::Empty => "The call is over: everybody left.",
        CallEnd::SlotClosed => "The call was closed by a room admin.",
        CallEnd::ConnectionClosed { reason, .. } => match reason {
            ConnectionLossReason::Budget => CONNECTION_LOST,
            ConnectionLossReason::Refused => "The call server refused the connection.",
            ConnectionLossReason::NeverConnected => "Could not connect to the call server.",
            ConnectionLossReason::TokenEndpointUnsupported => {
                "This homeserver does not support calls (no LiveKit token endpoint)."
            }
        },
    };
    Some(text.to_owned())
}

fn stream(participant: &Participant, kind: MediaStreamKind) -> Option<bool> {
    participant
        .streams
        .iter()
        .find(|stream| stream.kind == kind)
        .map(|stream| stream.muted)
}

/// One roster row. `speaking` comes from the active-speaker events.
pub fn participant(participant: &Participant, speaking: bool) -> CallParticipant {
    let mic = stream(participant, MediaStreamKind::Microphone);
    // A muted microphone and one that was never published look the same to
    // the user; a muted track is also not speaking.
    let mic_muted = mic.is_none_or(|muted| muted);
    CallParticipant {
        member_id: participant.member_id.clone(),
        user_id: participant.user_id.clone(),
        device_id: participant.device_id.clone(),
        is_local: participant.is_local,
        connected: participant.connection == ConnectionState::Connected,
        speaking: speaking && !mic_muted,
        mic_muted,
        camera_on: stream(participant, MediaStreamKind::Camera) == Some(false),
        screen_sharing: stream(participant, MediaStreamKind::ScreenShare) == Some(false),
        hand_raised: participant.hand_raised_at_ms.is_some(),
        undecryptable: participant.unable_to_decrypt.is_some(),
    }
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

/// Everything the UI shows about our call.
pub struct SessionInputs<'a> {
    pub room_id: &'a str,
    pub status: &'a RtcStatus,
    pub local: &'a LocalFlags,
    pub participants: &'a [Participant],
    pub speaking: &'a HashSet<String>,
    pub video: Vec<VideoStream>,
    pub encrypted: bool,
}

pub fn session_view(inputs: SessionInputs<'_>) -> CallSessionView {
    let participants = roster(inputs.participants, inputs.speaking);
    let ours = participants.iter().find(|p| p.is_local);
    CallSessionView {
        room_id: inputs.room_id.to_owned(),
        status: status(inputs.status),
        muted: inputs.local.muted,
        deafened: inputs.local.deafened,
        camera_on: ours.is_some_and(|p| p.camera_on),
        screen_sharing: ours.is_some_and(|p| p.screen_sharing),
        system_sound: SystemSoundState::Off,
        encrypted: inputs.encrypted,
        participants,
        video: inputs.video,
        notice: None,
    }
}

#[cfg(test)]
mod tests {
    use matrix_rtc_call::{MediaPhase, RingPhase};
    use matrix_rtc_call_sdk::StreamState;

    use super::*;
    use matrix_rtc_transport::StreamDemand;

    #[test]
    fn remote_video_is_asked_for() {
        for kind in [MediaStreamKind::Camera, MediaStreamKind::ScreenShare] {
            assert_eq!(
                remote_video_constraints().resolve(kind).demand,
                StreamDemand::Active
            );
        }
    }

    #[test]
    fn only_starting_a_call_rings_or_notifies() {
        assert!(matches!(
            call_kind(true, true),
            CallKind::Direct { ring: Some(ring) } if ring.lifetime_ms.is_none()
        ));
        assert!(matches!(
            call_kind(true, false),
            CallKind::Direct { ring: None }
        ));
        assert!(matches!(
            call_kind(false, true),
            CallKind::Group { notify: Some(notify) } if notify.mentions.room
        ));
        assert!(matches!(
            call_kind(false, false),
            CallKind::Group { notify: None }
        ));
    }

    fn member(
        id: &str,
        user: &str,
        local: bool,
        streams: &[(MediaStreamKind, bool)],
    ) -> Participant {
        Participant {
            member_id: id.to_owned(),
            user_id: user.to_owned(),
            device_id: Some("DEV".to_owned()),
            is_local: local,
            connection: ConnectionState::Connected,
            unable_to_decrypt: None,
            streams: streams
                .iter()
                .map(|&(kind, muted)| StreamState { kind, muted })
                .collect(),
            hand_raised_at_ms: None,
            hand_raised_position: None,
            joined_at_ms: None,
        }
    }

    #[test]
    fn muted_or_missing_microphone_shows_muted_and_never_speaking() {
        let silent = member("a", "@a:x", false, &[]);
        assert!(participant(&silent, true).mic_muted);
        assert!(!participant(&silent, true).speaking);

        let muted = member("b", "@b:x", false, &[(MediaStreamKind::Microphone, true)]);
        let row = participant(&muted, true);
        assert!(row.mic_muted && !row.speaking);

        let live = member("c", "@c:x", false, &[(MediaStreamKind::Microphone, false)]);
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
                (MediaStreamKind::Camera, true),
                (MediaStreamKind::ScreenShare, false),
            ],
        );
        let row = participant(&sharing, false);
        assert!(!row.camera_on, "a muted camera is off");
        assert!(row.screen_sharing);
    }

    #[test]
    fn unreachable_members_stay_listed_but_not_connected() {
        let mut gone = member("a", "@a:x", false, &[]);
        gone.connection = ConnectionState::Unreachable;
        assert!(!participant(&gone, false).connected);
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
    fn status_maps_to_the_phases() {
        assert_eq!(status(&RtcStatus::Connecting), CallStatus::Connecting);
        assert_eq!(
            status(&RtcStatus::Connected {
                since_ms: 1,
                degraded: false
            }),
            CallStatus::Connected
        );
        assert_eq!(
            status(&RtcStatus::Connected {
                since_ms: 1,
                degraded: true
            }),
            CallStatus::Reconnecting
        );
    }

    #[test]
    fn a_dm_call_waiting_for_the_callee_is_ringing_whatever_our_media_does() {
        let ringing = |media| RtcStatus::Calling {
            callee: "@bob:x".to_owned(),
            ring: RingPhase::Ringing {
                sent_at_ms: 1,
                lifetime_ms: 90_000,
            },
            media,
        };
        assert_eq!(
            status(&ringing(MediaPhase::Connecting)),
            CallStatus::Ringing
        );
        assert_eq!(
            status(&ringing(MediaPhase::Connected { degraded: false })),
            CallStatus::Ringing
        );
        let sending = RtcStatus::Calling {
            callee: "@bob:x".to_owned(),
            ring: RingPhase::Sending,
            media: MediaPhase::Connecting,
        };
        assert_eq!(status(&sending), CallStatus::Ringing);
    }

    #[test]
    fn leaving_ourselves_has_no_message_but_a_lost_connection_does() {
        assert_eq!(end_reason(&CallEnd::Left), None);
        assert_eq!(
            status(&RtcStatus::Ended {
                reason: CallEnd::Left
            }),
            CallStatus::Ended(None)
        );
        let lost = CallEnd::ConnectionClosed {
            reason: ConnectionLossReason::Budget,
            message: "debug text".to_owned(),
        };
        let message = end_reason(&lost).expect("a message");
        assert!(!message.contains("debug text"), "diagnostics stay in logs");
    }

    #[test]
    fn session_view_reports_our_own_flags() {
        let ours = member(
            "me",
            "@me:x",
            true,
            &[
                (MediaStreamKind::Microphone, false),
                (MediaStreamKind::ScreenShare, false),
            ],
        );
        let view = session_view(SessionInputs {
            room_id: "!r:x",
            status: &RtcStatus::Connecting,
            local: &LocalFlags {
                muted: true,
                deafened: false,
            },
            participants: &[ours],
            speaking: &HashSet::new(),
            video: Vec::new(),
            encrypted: true,
        });
        assert!(view.muted && view.screen_sharing && !view.camera_on && view.encrypted);
        assert_eq!(view.participants.len(), 1);
    }
}
