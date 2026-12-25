//! The call screen of a phone. It lies over the chat or list it was opened from, only opens when
//! the user asks for it, and goes away with the call.

/// How the call of a room stands for us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    Joining,
    In,
    /// It broke, or joining it failed, and the message is not closed yet.
    Broken,
    /// We are not in it; `others` may be.
    Out {
        others: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The user looks who is there before they join.
    Looking,
    /// They joined, and the news that we are in is still to come.
    Asked,
    /// We are or were in the call, or it told of a failure.
    Taken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CallScreen {
    pub room_id: String,
    /// The room is there for calls, so its screen also shows when nobody is in one.
    voice: bool,
    part: Part,
}

impl CallScreen {
    pub fn new(room_id: String, voice: bool) -> Self {
        Self {
            room_id,
            voice,
            part: Part::Looking,
        }
    }

    /// The user joins the call from here.
    pub fn asked(&mut self) {
        self.part = Part::Asked;
    }

    /// Takes in how the call stands now. Returns whether the screen stays: after our call it does
    /// not, even while others go on with it.
    pub fn follow(&mut self, standing: Standing) -> bool {
        match standing {
            Standing::Joining => true,
            Standing::In | Standing::Broken => {
                self.part = Part::Taken;
                true
            }
            Standing::Out { others } => {
                let there = others || self.voice;
                self.part == Part::Asked || (self.part == Part::Looking && there)
            }
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: Standing = Standing::Out { others: false };
    const OTHERS: Standing = Standing::Out { others: true };

    #[test]
    fn hanging_up_closes_the_screen_even_if_others_stay() {
        let mut screen = CallScreen::new("!a:x".into(), false);
        screen.asked();
        for standing in [EMPTY, Standing::Joining, Standing::In] {
            assert!(screen.follow(standing), "{standing:?}");
        }
        assert!(!screen.follow(OTHERS));
    }

    #[test]
    fn a_voice_room_shows_its_screen_before_anybody_is_there() {
        assert!(CallScreen::new("!a:x".into(), true).follow(EMPTY));
        assert!(!CallScreen::new("!a:x".into(), false).follow(EMPTY));
        assert!(CallScreen::new("!a:x".into(), false).follow(OTHERS));
    }

    #[test]
    fn a_failure_stays_until_its_message_is_closed() {
        let mut screen = CallScreen::new("!a:x".into(), false);
        screen.asked();
        assert!(screen.follow(Standing::Broken));
        // "Try again"
        screen.asked();
        assert!(screen.follow(EMPTY));
        assert!(screen.follow(Standing::Broken));
        assert!(!screen.follow(OTHERS));
    }
}
