//! With which of our keys each stream of ours is encrypted.
//!
//! LiveKit keeps that per track, and starts every track at key 0: a new one, and one that it
//! publishes again by itself after a lost connection. Whoever has left may still know key 0. So a
//! track gets no sound and no picture until its key is the current one.

use std::collections::HashMap;

#[cfg(test)]
mod spec;

/// The key in use for each identity we have; media servers may know us under different ones.
#[derive(Clone, Debug, Default)]
pub struct SendingKeys(HashMap<String, u8>);

impl SendingKeys {
    pub fn choose(&mut self, identity: &str, index: u8) {
        self.0.insert(identity.to_owned(), index);
    }

    /// What a track has to be set to. The first key until another one is chosen.
    pub fn index(&self, identity: &str) -> u8 {
        self.0.get(identity).copied().unwrap_or(0)
    }
}

/// Whether one track may be fed. The server names a track anew each time it is published, before
/// anything of it is sent.
#[derive(Clone, Debug, Default)]
pub struct KeyGate {
    /// The name under which the track last got the current key.
    keyed: Option<String>,
}

impl KeyGate {
    /// The track with this name encrypts with the current key.
    pub fn keyed(&mut self, track: &str) {
        self.keyed = Some(track.to_owned());
    }

    /// `track`: its name right now.
    pub fn is_open(&self, track: &str) -> bool {
        self.keyed.as_deref() == Some(track)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_track_gets_the_key_in_use_and_not_the_first_one() {
        let mut keys = SendingKeys::default();
        assert_eq!(keys.index("me"), 0);
        keys.choose("me", 3);
        keys.choose("me at another server", 7);
        assert_eq!(keys.index("me"), 3);
        assert_eq!(keys.index("somebody"), 0);
    }

    #[test]
    fn a_track_published_again_waits_for_its_key() {
        let mut gate = KeyGate::default();
        assert!(!gate.is_open("TR_1"));
        gate.keyed("TR_1");
        assert!(gate.is_open("TR_1"));
        assert!(!gate.is_open("TR_2"), "LiveKit published it again");
        gate.keyed("TR_2");
        assert!(gate.is_open("TR_2"));
    }
}
