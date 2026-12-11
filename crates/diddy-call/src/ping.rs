//! The ping of the call: the round trip to the call server, as WebRTC measures
//! it (`measureRoundTripMs` of the previous client).

use std::time::Duration;

use livekit::webrtc::stats::{IceCandidatePairState, RtcStats};

/// How often it is measured.
pub const EVERY: Duration = Duration::from_secs(3);
/// A report that takes longer is given up on.
pub const TIMEOUT: Duration = Duration::from_secs(3);

/// What one connection to the server reports, in seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RoundTrips {
    /// Of the network path in use (the ICE candidate pair).
    pub pair: Option<f64>,
    /// Of a stream we send, from the server's receiver reports.
    pub sent: Option<f64>,
}

pub fn round_trips(stats: &[RtcStats]) -> RoundTrips {
    let mut found = RoundTrips::default();
    for stat in stats {
        match stat {
            RtcStats::CandidatePair(pair) => {
                let pair = &pair.candidate_pair;
                if pair.nominated
                    && pair.state == Some(IceCandidatePairState::Succeeded)
                    && pair.current_round_trip_time > 0.
                {
                    found.pair = Some(pair.current_round_trip_time);
                }
            }
            RtcStats::RemoteInboundRtp(stream) if stream.remote_inbound.round_trip_time > 0. => {
                found.sent = Some(stream.remote_inbound.round_trip_time);
            }
            _ => {}
        }
    }
    found
}

/// The ping in milliseconds: of each connection its path's round trip, or
/// else its stream's, and the best of the connections. `None` while nothing
/// has been measured.
pub fn ping_ms(connections: &[RoundTrips]) -> Option<u32> {
    connections
        .iter()
        .filter_map(|connection| connection.pair.or(connection.sent))
        .map(|seconds| (seconds * 1000.).round() as u32)
        .min()
}

#[cfg(test)]
mod tests {
    use livekit::webrtc::stats::{CandidatePairStats, RemoteInboundRtpStats, dictionaries};

    use super::*;

    fn pair(nominated: bool, state: IceCandidatePairState, seconds: f64) -> RtcStats {
        RtcStats::CandidatePair(CandidatePairStats {
            candidate_pair: dictionaries::CandidatePairStats {
                nominated,
                state: Some(state),
                current_round_trip_time: seconds,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    fn stream(seconds: f64) -> RtcStats {
        RtcStats::RemoteInboundRtp(RemoteInboundRtpStats {
            remote_inbound: dictionaries::RemoteInboundRtpStreamStats {
                round_trip_time: seconds,
                ..Default::default()
            },
            ..Default::default()
        })
    }

    #[test]
    fn only_the_path_in_use_counts() {
        use IceCandidatePairState::{InProgress, Succeeded};
        let stats = [
            pair(false, Succeeded, 0.001),
            pair(true, InProgress, 0.002),
            pair(true, Succeeded, 0.),
            pair(true, Succeeded, 0.042),
        ];
        assert_eq!(round_trips(&stats).pair, Some(0.042));
        assert_eq!(round_trips(&[]), RoundTrips::default());
    }

    #[test]
    fn a_sent_stream_fills_in_where_the_path_says_nothing() {
        let found = round_trips(&[stream(0.), stream(0.08)]);
        assert_eq!(found.sent, Some(0.08));
        assert_eq!(ping_ms(&[found]), Some(80));
        let both = RoundTrips {
            pair: Some(0.05),
            sent: Some(0.02),
        };
        assert_eq!(ping_ms(&[both]), Some(50), "the path comes first");
    }

    #[test]
    fn the_best_connection_is_the_ping() {
        let connection = |seconds| RoundTrips {
            pair: Some(seconds),
            sent: None,
        };
        assert_eq!(ping_ms(&[connection(0.1204), connection(0.0356)]), Some(36));
        assert_eq!(ping_ms(&[RoundTrips::default()]), None);
        assert_eq!(ping_ms(&[]), None);
    }
}
