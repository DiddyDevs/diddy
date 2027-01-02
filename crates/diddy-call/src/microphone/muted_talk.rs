//! Local speech hint, measured in 10 ms microphone frames.
pub(super) struct MutedTalk {
    rest: u16,
    listen: u8,
    score: u8,
}

impl Default for MutedTalk {
    fn default() -> Self {
        // Ignore the end of the sentence during which we muted.
        Self {
            rest: 200,
            listen: 0,
            score: 0,
        }
    }
}

impl MutedTalk {
    pub(super) fn frame(&mut self, rms: f32, speech: impl FnOnce() -> f32) -> bool {
        if self.rest > 0 {
            self.rest -= 1;
            return false;
        }
        let loud = rms >= 500.0;
        let listen = loud || self.listen > 0;
        if loud {
            self.listen = 50;
        } else {
            self.listen = self.listen.saturating_sub(1);
        }
        if listen && speech() >= 0.85 {
            self.score += 1;
        } else {
            self.score = self.score.saturating_sub(1);
        }
        if self.score < 80 {
            return false;
        }
        self.rest = 6000;
        self.listen = 0;
        self.score = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_after_muting_and_again_after_a_minute() {
        let mut talk = MutedTalk::default();
        for rest in [200, 6000] {
            for _ in 0..rest {
                assert!(!talk.frame(500.0, || panic!("resting")));
            }
            for _ in 0..79 {
                assert!(!talk.frame(500.0, || 0.85));
            }
            assert!(talk.frame(500.0, || 0.85));
        }
    }

    #[test]
    fn silence_noise_and_short_words_do_not_trigger() {
        let mut talk = MutedTalk::default();
        for _ in 0..500 {
            assert!(!talk.frame(0.0, || panic!("quiet")));
        }
        for _ in 0..300 {
            assert!(!talk.frame(2000.0, || 0.84));
        }
        for _ in 0..3 {
            for _ in 0..50 {
                assert!(!talk.frame(600.0, || 1.0));
            }
            for _ in 0..50 {
                assert!(!talk.frame(499.0, || 0.0));
            }
            assert!(!talk.frame(499.0, || panic!("quiet again")));
        }
    }
}
