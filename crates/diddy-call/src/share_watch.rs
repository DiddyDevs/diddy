//! Screen shares only on request: somebody else's share is neither downloaded
//! nor played until we choose to watch it (`shareWatch.ts` of the previous
//! client).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use matrix_rtc_transport::{MediaConstraints, MediaStreamKind, QualityLimit, VideoDetail};

/// A share missing this long has ended; a shorter gap is a reconnect.
const GONE_AFTER: Duration = Duration::from_secs(5);

/// The shares we chose to watch, by member. A choice lasts as long as that
/// share: one that ends and starts again has to be opened again.
#[derive(Debug, Default)]
pub struct ShareWatch {
    /// With the time the share was first seen missing.
    watched: HashMap<String, Option<Instant>>,
}

impl ShareWatch {
    pub fn set(&mut self, member: &str, watch: bool) {
        if watch {
            self.watched.insert(member.to_owned(), None);
        } else {
            self.watched.remove(member);
        }
    }

    pub fn is_watched(&self, member: &str) -> bool {
        self.watched.contains_key(member)
    }

    /// The members we watch.
    pub fn members(&self) -> HashSet<String> {
        self.watched.keys().cloned().collect()
    }

    /// Takes note of who is sharing at `now` and forgets the choices for
    /// shares that have ended.
    pub fn update(&mut self, sharing: &HashSet<String>, now: Instant) {
        self.watched.retain(|member, missing_since| {
            if missing_since.is_some_and(|since| now.duration_since(since) > GONE_AFTER) {
                return false;
            }
            if sharing.contains(member) {
                *missing_since = None;
            } else {
                missing_since.get_or_insert(now);
            }
            true
        });
    }
}

/// Whether we receive a stream: a screen share, picture and sound, only while
/// we watch it.
pub fn receives(kind: MediaStreamKind, watched: bool) -> bool {
    match kind {
        MediaStreamKind::ScreenShare | MediaStreamKind::ScreenShareAudio => watched,
        MediaStreamKind::Microphone | MediaStreamKind::Camera => true,
        _ => false,
    }
}

/// What we ask the server about a screen share's picture and sound. Released,
/// it sends nothing. Watched, the picture is asked for at its full size: with
/// no explicit request the SFU is free to settle on a lower simulcast layer,
/// and the text of a share is unreadable there.
pub fn share_constraints(watched: bool) -> MediaConstraints {
    MediaConstraints {
        enabled: watched,
        visible: watched,
        detail: if watched {
            VideoDetail::Quality(QualityLimit::High)
        } else {
            VideoDetail::Auto
        },
    }
}

#[cfg(test)]
mod tests {
    use matrix_rtc_transport::StreamDemand;

    use super::*;

    fn sharing(members: &[&str]) -> HashSet<String> {
        members.iter().map(|m| (*m).to_owned()).collect()
    }

    #[test]
    fn a_watched_share_is_asked_for_in_full_quality() {
        assert_eq!(
            share_constraints(true)
                .resolve(MediaStreamKind::ScreenShare)
                .detail,
            VideoDetail::Quality(QualityLimit::High)
        );
    }

    #[test]
    fn a_share_is_only_received_once_we_watch_it() {
        for kind in [
            MediaStreamKind::ScreenShare,
            MediaStreamKind::ScreenShareAudio,
        ] {
            assert!(!receives(kind, false));
            assert!(receives(kind, true));
            assert_eq!(
                share_constraints(false).resolve(kind).demand,
                StreamDemand::Off
            );
            assert_eq!(
                share_constraints(true).resolve(kind).demand,
                StreamDemand::Active
            );
        }
        // Voices and cameras need no opening.
        assert!(receives(MediaStreamKind::Microphone, false));
        assert!(receives(MediaStreamKind::Camera, false));
    }

    #[test]
    fn watching_is_a_choice_per_member_that_can_be_taken_back() {
        let mut watch = ShareWatch::default();
        assert!(!watch.is_watched("a"));
        watch.set("a", true);
        assert!(watch.is_watched("a") && !watch.is_watched("b"));
        assert_eq!(watch.members(), sharing(&["a"]));
        watch.set("a", false);
        assert!(!watch.is_watched("a"));
    }

    #[test]
    fn the_choice_survives_a_short_gap_but_not_the_end_of_the_share() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut watch = ShareWatch::default();
        watch.set("a", true);
        watch.update(&sharing(&["a"]), at(0));
        // A reconnect: gone and back within seconds.
        watch.update(&sharing(&[]), at(1));
        watch.update(&sharing(&["a"]), at(3));
        assert!(watch.is_watched("a"));
        // The share ends, and a new one starts much later: nothing happened in
        // between to forget it, so it is forgotten on seeing the new one.
        watch.update(&sharing(&[]), at(10));
        watch.update(&sharing(&["a"]), at(60));
        assert!(!watch.is_watched("a"));
    }

    #[test]
    fn a_long_running_share_stays_watched() {
        let start = Instant::now();
        let mut watch = ShareWatch::default();
        watch.set("a", true);
        for minute in 0..10 {
            watch.update(&sharing(&["a"]), start + Duration::from_secs(60 * minute));
        }
        assert!(watch.is_watched("a"));
    }
}
