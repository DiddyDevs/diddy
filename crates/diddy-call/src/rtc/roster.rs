//! Who is at a media server and what they send, and what to report when that changes.
//!
//! LiveKit's events come after the fact: by the time one is read, the room may be further on. So
//! an event only says that something changed, and what is reported is the difference between the
//! room as it is and as it was last reported.

use std::collections::BTreeMap;

use diddy_rtc::media::StreamKind;
use diddy_rtc::port::LinkEvent;

/// A stream that somebody offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    /// The server's name for it, another one each time it is published.
    pub track: String,
    pub muted: bool,
    pub encrypted: bool,
}

/// By identity.
pub type Roster = BTreeMap<String, BTreeMap<StreamKind, Offer>>;

/// One stream of each kind. Whoever publishes a second one of a kind keeps the one we know until
/// it is gone.
pub fn choose(
    known: Option<&BTreeMap<StreamKind, Offer>>,
    offers: Vec<(StreamKind, Offer)>,
) -> BTreeMap<StreamKind, Offer> {
    let mut chosen = BTreeMap::<StreamKind, Offer>::new();
    for (kind, offer) in offers {
        let is_known = |offer: &Offer| {
            known
                .and_then(|known| known.get(&kind))
                .is_some_and(|known| known.track == offer.track)
        };
        let better = chosen
            .get(&kind)
            .is_none_or(|other| (is_known(&offer), &other.track) > (is_known(other), &offer.track));
        if better {
            chosen.insert(kind, offer);
        }
    }
    chosen
}

pub fn stream_event(identity: &str, kind: StreamKind, offer: &Offer) -> LinkEvent {
    LinkEvent::Stream {
        identity: identity.to_owned(),
        kind,
        muted: offer.muted,
        encrypted: offer.encrypted,
    }
}

/// Whoever of `everybody` speaks, the loudest first.
pub fn speaking(everybody: Vec<(String, bool, f32)>) -> Vec<(String, f32)> {
    let mut speaking: Vec<_> = everybody
        .into_iter()
        .filter(|(_, speaks, _)| *speaks)
        .map(|(identity, _, level)| {
            let level = if level.is_nan() { 0.0 } else { level };
            (identity, level.clamp(0.0, 1.0))
        })
        .collect();
    speaking.sort_by(|(a, a_level), (b, b_level)| b_level.total_cmp(a_level).then(a.cmp(b)));
    speaking
}

/// What to report to get from `before` to `after`.
pub fn changes(before: &Roster, after: &Roster) -> Vec<LinkEvent> {
    let mut events = Vec::new();
    let nothing = BTreeMap::new();
    for (identity, old) in before {
        let new = after.get(identity).unwrap_or(&nothing);
        for (kind, offer) in old {
            if new.get(kind).is_none_or(|new| new.track != offer.track) {
                events.push(LinkEvent::StreamGone {
                    identity: identity.clone(),
                    kind: *kind,
                });
            }
        }
        if !after.contains_key(identity) {
            events.push(LinkEvent::Left {
                identity: identity.clone(),
            });
        }
    }
    for (identity, new) in after {
        let old = before.get(identity);
        if old.is_none() {
            events.push(LinkEvent::Joined {
                identity: identity.clone(),
            });
        }
        for (kind, offer) in new {
            if old.and_then(|old| old.get(kind)) != Some(offer) {
                events.push(stream_event(identity, *kind, offer));
            }
        }
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use StreamKind::{Camera, Microphone};

    fn offer(track: &str) -> Offer {
        Offer {
            track: track.into(),
            muted: false,
            encrypted: true,
        }
    }

    fn roster(people: &[(&str, &[(StreamKind, Offer)])]) -> Roster {
        people
            .iter()
            .map(|(identity, offers)| ((*identity).into(), choose(None, offers.to_vec())))
            .collect()
    }

    fn joined(identity: &str) -> LinkEvent {
        LinkEvent::Joined {
            identity: identity.into(),
        }
    }

    fn gone(identity: &str, kind: StreamKind) -> LinkEvent {
        LinkEvent::StreamGone {
            identity: identity.into(),
            kind,
        }
    }

    #[test]
    fn whoever_is_there_already_is_reported_with_their_streams() {
        let now = roster(&[("mia", &[(Microphone, offer("TR_1"))]), ("tom", &[])]);
        assert_eq!(
            changes(&Roster::new(), &now),
            [
                joined("mia"),
                stream_event("mia", Microphone, &offer("TR_1")),
                joined("tom"),
            ]
        );
        assert_eq!(changes(&now, &now), []);
    }

    #[test]
    fn streams_go_before_whoever_sent_them() {
        let before = roster(&[("mia", &[(Microphone, offer("TR_1"))])]);
        assert_eq!(
            changes(&before, &Roster::new()),
            [
                gone("mia", Microphone),
                LinkEvent::Left {
                    identity: "mia".into()
                },
            ]
        );
    }

    #[test]
    fn a_muted_stream_is_reported_again_and_a_new_one_as_new() {
        let before = roster(&[("mia", &[(Microphone, offer("TR_1"))])]);
        let muted = Offer {
            muted: true,
            ..offer("TR_1")
        };
        let after = roster(&[("mia", &[(Microphone, muted.clone())])]);
        assert_eq!(
            changes(&before, &after),
            [stream_event("mia", Microphone, &muted)]
        );
        // They were away and are back, and we only look now.
        let after = roster(&[("mia", &[(Microphone, offer("TR_2"))])]);
        assert_eq!(
            changes(&before, &after),
            [
                gone("mia", Microphone),
                stream_event("mia", Microphone, &offer("TR_2")),
            ]
        );
    }

    #[test]
    fn everybody_who_speaks_is_there_with_a_sound_level() {
        let person = |name: &str, speaks, level| (name.to_owned(), speaks, level);
        assert_eq!(
            speaking(vec![
                person("mia", true, 0.2),
                person("tom", false, 0.9),
                person("ada", true, 7.0),
                person("eve", true, f32::NAN),
            ]),
            [
                ("ada".to_owned(), 1.0),
                ("mia".to_owned(), 0.2),
                ("eve".to_owned(), 0.0),
            ]
        );
    }

    #[test]
    fn a_second_stream_of_a_kind_waits_until_the_first_is_gone() {
        let both = vec![(Camera, offer("TR_1")), (Camera, offer("TR_2"))];
        let known = BTreeMap::from([(Camera, offer("TR_2"))]);
        for offers in [both.clone(), both.iter().rev().cloned().collect()] {
            assert_eq!(choose(None, offers.clone())[&Camera], offer("TR_1"));
            assert_eq!(choose(Some(&known), offers)[&Camera], offer("TR_2"));
        }
        let left = vec![(Camera, offer("TR_1"))];
        assert_eq!(choose(Some(&known), left)[&Camera], offer("TR_1"));
    }
}
