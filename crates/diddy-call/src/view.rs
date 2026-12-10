//! Plain-data call state handed to the UI.
//!
//! Nothing here depends on LiveKit, Matrix or GPUI, so every build of the
//! workspace (with or without the `livekit` feature) shares these types.

use std::sync::{Arc, Mutex, PoisonError};

/// A decoded video frame in BGRA byte order (what GPUI's `RenderImage` wants).
#[derive(Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Holds the newest frame of one video track.
///
/// Frames arrive faster than the UI paints, so instead of queueing them the
/// media thread overwrites the slot and the UI polls it: memory stays bounded
/// no matter how slow the UI is.
#[derive(Clone, Default)]
pub struct FrameSlot {
    inner: Arc<Mutex<SlotState>>,
}

#[derive(Default)]
struct SlotState {
    generation: u64,
    frame: Option<Arc<VideoFrame>>,
}

impl FrameSlot {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the stored frame.
    pub fn publish(&self, frame: VideoFrame) {
        let mut state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        state.generation += 1;
        state.frame = Some(Arc::new(frame));
    }

    /// The newest frame and its generation, if one arrived since `seen`.
    pub fn newer_than(&self, seen: u64) -> Option<(u64, Arc<VideoFrame>)> {
        let state = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if state.generation > seen {
            state.frame.clone().map(|frame| (state.generation, frame))
        } else {
            None
        }
    }

    /// Whether two handles refer to the same track.
    pub fn same_as(&self, other: &FrameSlot) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl std::fmt::Debug for FrameSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FrameSlot")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VideoSource {
    Camera,
    ScreenShare,
}

/// A video track the UI can render.
#[derive(Clone, Debug)]
pub struct VideoStream {
    /// Roster key of the participant (`member.id`).
    pub member_id: String,
    pub user_id: String,
    pub source: VideoSource,
    pub slot: FrameSlot,
    pub is_local: bool,
}

/// One row in the call panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallParticipant {
    /// Roster key (`member.id`): unique per join, so a user on two devices
    /// shows twice.
    pub member_id: String,
    pub user_id: String,
    pub device_id: Option<String>,
    pub is_local: bool,
    /// Their media connection works (as opposed to only being listed in the
    /// room, e.g. while their SFU is unreachable).
    pub connected: bool,
    pub speaking: bool,
    pub mic_muted: bool,
    pub camera_on: bool,
    pub screen_sharing: bool,
    pub hand_raised: bool,
    /// Their media arrives but cannot be decrypted (their key has not reached
    /// us yet): the tile shows the avatar instead of video.
    pub undecryptable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallStatus {
    /// Fetching credentials and connecting to the media server.
    Connecting,
    /// A one-to-one call we started, still waiting for the other person to
    /// pick up. Leaving cancels the ring.
    Ringing,
    Connected,
    /// Signalling or media is down and being restored.
    Reconnecting,
    /// The call ended; carries the reason if it was not the user leaving.
    Ended(Option<String>),
}

/// The microphone and sound switches of a call, also what a join starts with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallAudio {
    /// The microphone is off.
    pub muted: bool,
    /// Everybody else is silenced.
    pub deafened: bool,
}

/// A soundboard clip to play into the call: the decoded audio and its volumes.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipAudio {
    /// Interleaved samples in -1.0..=1.0.
    pub samples: Vec<f32>,
    pub channels: u16,
    pub sample_rate: u32,
    /// The clip's own volume in percent, for everybody.
    pub volume: u8,
    /// How loud we hear it ourselves, in percent of the clip's volume.
    pub local_volume: u8,
}

/// Why a call ended, where the UI treats it specially ([`CallStatus::Ended`]).
pub const CALL_DECLINED: &str = "The call was declined.";
pub const CONNECTION_LOST: &str = "The connection to the call server was lost.";

/// Our own call session, rebuilt and re-sent whenever something changes.
#[derive(Clone, Debug)]
pub struct CallSessionView {
    pub room_id: String,
    pub status: CallStatus,
    pub muted: bool,
    pub deafened: bool,
    pub camera_on: bool,
    pub screen_sharing: bool,
    /// Media is end-to-end encrypted with per-participant keys.
    pub encrypted: bool,
    pub participants: Vec<CallParticipant>,
    pub video: Vec<VideoStream>,
    /// A non-fatal problem worth telling the user about (no microphone, ...).
    pub notice: Option<String>,
}

/// A camera, microphone, or speaker and the identifier used to select it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaDevice {
    pub id: String,
    pub name: String,
}

pub type AudioDevice = MediaDevice;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioDevices {
    pub inputs: Vec<AudioDevice>,
    pub outputs: Vec<AudioDevice>,
}

/// A window or screen that can be shared.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareSource {
    pub id: u64,
    pub title: String,
    /// A single window rather than a whole screen.
    pub is_window: bool,
}

/// One device in a room's call, seen without joining it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallMember {
    pub user_id: String,
    /// Not known for every membership, e.g. in unencrypted rooms.
    pub device_id: Option<String>,
}

#[derive(Clone, Debug)]
pub enum CallEvent {
    /// Who is in a room's call right now (Matrix user IDs, one per device);
    /// empty when there is no call.
    RoomCall {
        room_id: String,
        participants: Vec<String>,
    },
    /// Why we may not start or join a room's call, in words for the user;
    /// `None` once we may.
    RoomCallAccess {
        room_id: String,
        blocked: Option<String>,
    },
    /// Our active call, or `None` once it is over.
    Session(Option<CallSessionView>),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: u32) -> VideoFrame {
        VideoFrame {
            width,
            height: 1,
            bgra: vec![0; width as usize * 4],
        }
    }

    #[test]
    fn slot_only_yields_new_frames() {
        let slot = FrameSlot::new();
        assert!(slot.newer_than(0).is_none());
        slot.publish(frame(2));
        let (generation, first) = slot.newer_than(0).expect("a frame");
        assert_eq!(first.width, 2);
        assert!(slot.newer_than(generation).is_none());
        slot.publish(frame(3));
        slot.publish(frame(4));
        let (newest, latest) = slot.newer_than(generation).expect("a newer frame");
        assert_eq!(latest.width, 4, "older frames are dropped");
        assert!(newest > generation);
    }

    #[test]
    fn clones_share_the_slot() {
        let slot = FrameSlot::new();
        let other = slot.clone();
        assert!(slot.same_as(&other));
        assert!(!slot.same_as(&FrameSlot::new()));
        other.publish(frame(1));
        assert!(slot.newer_than(0).is_some());
    }
}
