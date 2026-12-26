//! How loud people play in calls, for us only, as it is remembered on this
//! device: per person rather than per call, for their voice and for the sound of
//! their screen share.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// At most this many people are remembered for each [`Sound`]; those changed
/// longest ago go first.
const MOST: usize = 500;

const FULL: u8 = 100;

/// Which sound of a person a volume is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// Their microphone.
    Voice,
    /// The sound of their screen share.
    Stream,
}

/// The volume of one person, for us only. Nothing is sent to anyone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberVolume {
    /// Where the slider stands, 0 to 100.
    pub percent: u8,
    /// "Mute for me": silent, while the slider keeps its level.
    #[serde(default)]
    pub muted: bool,
}

impl Default for MemberVolume {
    fn default() -> Self {
        Self {
            percent: FULL,
            muted: false,
        }
    }
}

impl MemberVolume {
    /// What playback uses, 0 to 1.
    pub fn effective(self) -> f32 {
        if self.muted {
            0.
        } else {
            f32::from(self.percent.min(FULL)) / f32::from(FULL)
        }
    }

    /// Silent, by the mute button or by the slider at 0.
    pub fn is_silent(self) -> bool {
        self.muted || self.percent == 0
    }

    /// The slider at `fraction`, in whole percent.
    pub fn with_level(self, fraction: f32) -> Self {
        let percent = if fraction.is_finite() {
            (fraction.clamp(0., 1.) * f32::from(FULL)).round() as u8
        } else {
            self.percent
        };
        Self {
            percent,
            muted: false,
        }
    }

    /// The mute button: silences a person who plays, and brings back the
    /// last level for one who is silent. A slider pulled down to 0 comes
    /// back at full volume, since 0 would still be silent.
    pub fn toggled(self) -> Self {
        if self.is_silent() {
            Self {
                percent: if self.percent > 0 { self.percent } else { FULL },
                muted: false,
            }
        } else {
            Self {
                percent: self.percent,
                muted: true,
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Person {
    user: String,
    #[serde(flatten)]
    volume: MemberVolume,
}

/// Everybody whose volume was changed, the last change last.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallVolumes {
    voices: Vec<Person>,
    streams: Vec<Person>,
}

impl CallVolumes {
    fn people(&self, sound: Sound) -> &[Person] {
        match sound {
            Sound::Voice => &self.voices,
            Sound::Stream => &self.streams,
        }
    }

    pub fn of(&self, user_id: &str, sound: Sound) -> MemberVolume {
        self.people(sound)
            .iter()
            .find(|person| person.user == user_id)
            .map_or_else(MemberVolume::default, |person| person.volume)
    }

    /// Remembers `volume`. Somebody at full volume needs no entry.
    pub fn set(&mut self, user_id: &str, sound: Sound, volume: MemberVolume) {
        let people = match sound {
            Sound::Voice => &mut self.voices,
            Sound::Stream => &mut self.streams,
        };
        people.retain(|person| person.user != user_id);
        if volume != MemberVolume::default() {
            people.push(Person {
                user: user_id.to_owned(),
                volume,
            });
        }
        let excess = people.len().saturating_sub(MOST);
        people.drain(..excess);
    }

    pub fn is_empty(&self) -> bool {
        self.voices.is_empty() && self.streams.is_empty()
    }

    /// What the call plays people at, by user ID and whether it is the sound of
    /// their screen share.
    pub fn gains(&self) -> HashMap<(String, bool), f32> {
        [(Sound::Voice, false), (Sound::Stream, true)]
            .into_iter()
            .flat_map(|(sound, stream)| {
                self.people(sound)
                    .iter()
                    .map(move |person| ((person.user.clone(), stream), person.volume.effective()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALICE: &str = "@alice:example.org";
    const BOB: &str = "@bob:example.org";

    fn at(level: f32) -> MemberVolume {
        MemberVolume::default().with_level(level)
    }

    #[test]
    fn muting_keeps_the_level_for_unmuting() {
        let muted = at(0.42).toggled();
        assert_eq!(muted.effective(), 0.);
        assert_eq!(muted.toggled().effective(), 0.42);
    }

    #[test]
    fn moving_the_slider_ends_a_mute() {
        let volume = MemberVolume::default().toggled().with_level(0.7);
        assert!(!volume.muted);
        assert_eq!(volume.effective(), 0.7);
    }

    #[test]
    fn a_slider_at_zero_is_muted_and_unmutes_to_full() {
        assert!(at(0.).is_silent());
        assert_eq!(at(0.).toggled().effective(), 1.);
    }

    #[test]
    fn levels_are_whole_percents_within_bounds() {
        assert_eq!(at(1.5).effective(), 1.);
        assert_eq!(at(-1.).effective(), 0.);
        assert_eq!(at(0.3).with_level(f32::NAN).effective(), 0.3);
        assert_eq!(at(0.4242).effective(), 0.42);
    }

    #[test]
    fn a_person_keeps_their_volume_for_each_sound() {
        let mut volumes = CallVolumes::default();
        volumes.set(ALICE, Sound::Voice, at(0.4));
        volumes.set(ALICE, Sound::Stream, at(0.2).toggled());
        assert_eq!(volumes.of(ALICE, Sound::Voice), at(0.4));
        assert_eq!(volumes.of(BOB, Sound::Voice), MemberVolume::default());
        let gains = volumes.gains();
        assert_eq!(gains.len(), 2);
        assert_eq!(gains[&(ALICE.to_owned(), false)], 0.4);
        assert_eq!(gains[&(ALICE.to_owned(), true)], 0.);

        let stored = serde_json::to_string(&volumes).expect("json");
        let read: CallVolumes = serde_json::from_str(&stored).expect("read");
        assert_eq!(read, volumes);
        assert_eq!(read.of(ALICE, Sound::Stream).toggled(), at(0.2));
    }

    #[test]
    fn full_volume_is_not_stored() {
        let mut volumes = CallVolumes::default();
        volumes.set(ALICE, Sound::Voice, at(0.4));
        volumes.set(ALICE, Sound::Voice, at(1.));
        assert!(volumes.is_empty());
    }

    #[test]
    fn those_changed_longest_ago_are_forgotten_first() {
        let mut volumes = CallVolumes::default();
        for n in 0..MOST {
            volumes.set(&format!("@{n}:example.org"), Sound::Voice, at(0.5));
        }
        volumes.set("@0:example.org", Sound::Voice, at(0.6));
        volumes.set(ALICE, Sound::Voice, at(0.4));
        assert_eq!(volumes.voices.len(), MOST);
        assert_eq!(volumes.of("@0:example.org", Sound::Voice), at(0.6));
        assert_eq!(
            volumes.of("@1:example.org", Sound::Voice),
            MemberVolume::default()
        );
    }
}
