//! What to receive of what others send.

use diddy_rtc::media::{Demand, StreamKind};

/// More than any picture has. A server gives the largest one it has to whoever asks for that.
const LARGEST: u32 = 16_384;

/// What is wanted of a stream nobody has asked about. A camera waits for somebody to look at it,
/// and a share until it is watched.
pub fn first_demand(kind: StreamKind) -> Demand {
    match kind {
        StreamKind::Microphone => Demand::Full,
        StreamKind::Camera => Demand::Paused,
        StreamKind::ScreenShare | StreamKind::ScreenShareAudio => Demand::Off,
    }
}

/// Whether a stream may be received at all. In an encrypted call LiveKit would play one that is
/// not encrypted as if nothing were wrong; the other way round it would play noise.
pub fn may_receive(call_encrypted: bool, stream_encrypted: bool) -> bool {
    call_encrypted == stream_encrypted
}

/// What to ask of the server for a stream we are subscribed to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quality {
    pub enabled: bool,
    /// The server picks the smallest encoding that fills this. Asking for a size and not for one
    /// of LiveKit's three qualities, as those only exist for streams with several encodings.
    pub size: Option<(u32, u32)>,
}

pub fn quality(kind: StreamKind, demand: Demand) -> Quality {
    let size = match demand {
        Demand::Off | Demand::Paused => {
            return Quality {
                enabled: false,
                size: None,
            };
        }
        Demand::Full => (LARGEST, LARGEST),
        // Without a size the server would send the smallest encoding.
        Demand::Size { width, height } => (width.clamp(1, LARGEST), height.clamp(1, LARGEST)),
    };
    Quality {
        enabled: true,
        size: kind.is_video().then_some(size),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StreamKind::{Camera, Microphone, ScreenShare, ScreenShareAudio};

    #[test]
    fn only_voices_are_received_without_asking() {
        assert_eq!(first_demand(Microphone), Demand::Full);
        assert_eq!(first_demand(Camera), Demand::Paused, "ready to go on");
        for kind in [ScreenShare, ScreenShareAudio] {
            assert_eq!(first_demand(kind), Demand::Off);
        }
    }

    #[test]
    fn a_stream_is_as_encrypted_as_its_call_or_not_received() {
        assert!(may_receive(true, true) && may_receive(false, false));
        assert!(!may_receive(true, false), "it would be heard in the clear");
        assert!(!may_receive(false, true), "it would be noise");
    }

    #[test]
    fn demand_becomes_a_size() {
        let paused = Quality {
            enabled: false,
            size: None,
        };
        let sized = |size| Quality {
            enabled: true,
            size: Some(size),
        };
        assert_eq!(quality(Camera, Demand::Off), paused);
        assert_eq!(quality(Camera, Demand::Paused), paused);
        assert_eq!(quality(Camera, Demand::Full), sized((LARGEST, LARGEST)));
        let asks = |width, height| quality(Camera, Demand::Size { width, height });
        assert_eq!(asks(320, 180), sized((320, 180)));
        assert_eq!(asks(0, 0), sized((1, 1)), "the smallest, but some");
        assert_eq!(asks(u32::MAX, 10), sized((LARGEST, 10)));
        let sound = Quality {
            enabled: true,
            size: None,
        };
        assert_eq!(quality(Microphone, Demand::Full), sound);
    }
}
