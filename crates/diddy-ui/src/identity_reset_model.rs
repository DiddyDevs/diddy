//! One reset of the identity as its dialogs follow it. The answers of the core
//! come while the person may cancel, move on to another dialog, switch the
//! account or start again; this says what each answer still means.
//! `views/security.rs` only draws it.

use diddy_core::{ResetEnd, ResetStep};

#[cfg(test)]
mod spec;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// The question is on screen, or nothing is.
    #[default]
    Idle,
    /// The server is asked to reset. `left`: the dialog gave way meanwhile.
    Asking { left: bool },
    /// Waiting for the approval on the account's page.
    Approving,
    /// Waiting failed; the approval still counts.
    Interrupted,
    /// Called off while waiting; what became of it is not known yet.
    Cancelling,
}

/// What the dialogs do with an answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Next<E> {
    Nothing,
    /// Open this page and wait for the approval there.
    Approve(String),
    /// Take the reset back: nobody is waiting for it any more.
    CallOff,
    /// Ask to save a new recovery key.
    NewKey,
    /// Back to where the reset was opened from.
    Back,
    /// Back to the question, saying why it did not work.
    Failed(E),
    /// Offer to wait again, saying why waiting failed.
    Interrupted(String),
}

#[derive(Clone, Debug, Default)]
pub struct IdentityReset {
    /// The session it is about.
    session: String,
    /// Counts the requests; an answer names the one it is for.
    run: u64,
    phase: Phase,
}

impl IdentityReset {
    /// The question is opened for `session`. Nothing asked before is waited
    /// for any more.
    pub fn open(&mut self, session: String) {
        self.session = session;
        self.phase = Phase::Idle;
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Whether the question waits for the server's first answer.
    pub fn is_asking(&self) -> bool {
        self.phase == Phase::Asking { left: false }
    }

    /// The red button. The number to hand back with the answers, or `None`
    /// while a reset is under way.
    pub fn begin(&mut self) -> Option<u64> {
        if self.phase != Phase::Idle {
            return None;
        }
        self.run += 1;
        self.phase = Phase::Asking { left: false };
        Some(self.run)
    }

    /// "Try Again" after waiting failed.
    pub fn retry(&mut self) -> Option<u64> {
        if self.phase != Phase::Interrupted {
            return None;
        }
        self.run += 1;
        self.phase = Phase::Approving;
        Some(self.run)
    }

    /// Cancel, or another dialog takes the place of this one. Whether there
    /// is nothing to wait for, so the dialog can go at once.
    pub fn cancel(&mut self) -> bool {
        match self.phase {
            Phase::Idle | Phase::Interrupted => {
                self.phase = Phase::Idle;
                true
            }
            Phase::Asking { .. } => {
                self.phase = Phase::Asking { left: true };
                false
            }
            Phase::Approving | Phase::Cancelling => {
                self.phase = Phase::Cancelling;
                false
            }
        }
    }

    /// Whether an answer to `run` still counts: it is the newest request and
    /// its session is the one `on_screen`.
    fn answers(&self, run: u64, on_screen: Option<&str>) -> bool {
        run == self.run && on_screen == Some(self.session.as_str())
    }

    /// The answer to the first request.
    pub fn begun<E>(
        &mut self,
        run: u64,
        on_screen: Option<&str>,
        result: Result<ResetStep, E>,
    ) -> Next<E> {
        let Phase::Asking { left } = self.phase else {
            return Next::Nothing;
        };
        if !self.answers(run, on_screen) {
            return Next::Nothing;
        }
        self.phase = Phase::Idle;
        match result {
            Ok(ResetStep::Done) => Next::NewKey,
            Ok(ResetStep::Approve { .. }) if left => Next::CallOff,
            Ok(ResetStep::Approve { url }) => {
                self.phase = Phase::Approving;
                Next::Approve(url)
            }
            Err(_) if left => Next::Nothing,
            Err(err) => Next::Failed(err),
        }
    }

    /// The end of the wait for the approval. A reset that went through counts,
    /// whatever was pressed meanwhile.
    pub fn finished<E>(
        &mut self,
        run: u64,
        on_screen: Option<&str>,
        result: Result<ResetEnd, E>,
    ) -> Next<E> {
        let cancelling = match self.phase {
            Phase::Approving => false,
            Phase::Cancelling => true,
            _ => return Next::Nothing,
        };
        if !self.answers(run, on_screen) {
            return Next::Nothing;
        }
        self.phase = Phase::Idle;
        if matches!(result, Ok(ResetEnd::Reset)) {
            return Next::NewKey;
        }
        match result {
            Ok(ResetEnd::Interrupted(why)) if !cancelling => {
                self.phase = Phase::Interrupted;
                Next::Interrupted(why)
            }
            // Called off: the old identity stays.
            Ok(_) => Next::Back,
            Err(err) => Next::Failed(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approve() -> Result<ResetStep, &'static str> {
        Ok(ResetStep::Approve {
            url: "https://example.org/reset".into(),
        })
    }

    /// A reset that waits for its approval, and the number of its request.
    fn approving() -> (IdentityReset, u64) {
        let mut reset = IdentityReset::default();
        reset.open("DEVICE".into());
        let run = reset.begin().unwrap();
        assert!(reset.is_asking());
        assert_eq!(
            reset.begun(run, Some("DEVICE"), approve()),
            Next::Approve("https://example.org/reset".into())
        );
        (reset, run)
    }

    type Answer = Result<ResetEnd, &'static str>;

    #[test]
    fn a_reset_without_an_approval_asks_for_a_new_key() {
        let mut reset = IdentityReset::default();
        reset.open("DEVICE".into());
        let run = reset.begin().unwrap();
        assert_eq!(reset.begin(), None);
        let answer: Result<ResetStep, &str> = Ok(ResetStep::Done);
        assert_eq!(reset.begun(run, Some("DEVICE"), answer), Next::NewKey);
    }

    #[test]
    fn a_reset_that_went_through_counts_after_cancel() {
        let (mut reset, run) = approving();
        assert!(!reset.cancel());
        let answer: Answer = Ok(ResetEnd::Reset);
        assert_eq!(reset.finished(run, Some("DEVICE"), answer), Next::NewKey);
    }

    #[test]
    fn cancel_goes_back_once_the_reset_is_called_off() {
        let (mut reset, run) = approving();
        assert!(!reset.cancel());
        assert_eq!(reset.phase(), Phase::Cancelling);
        let answer: Answer = Ok(ResetEnd::Cancelled);
        assert_eq!(reset.finished(run, Some("DEVICE"), answer), Next::Back);
        assert_eq!(reset.phase(), Phase::Idle);
    }

    #[test]
    fn a_failed_wait_can_be_taken_up_again_or_left_at_once() {
        let (mut reset, run) = approving();
        let lost: Answer = Ok(ResetEnd::Interrupted("offline".into()));
        assert_eq!(
            reset.finished(run, Some("DEVICE"), lost.clone()),
            Next::Interrupted("offline".into())
        );
        let again = reset.retry().unwrap();
        assert_ne!(again, run);
        reset.finished(again, Some("DEVICE"), lost);
        assert!(reset.cancel());
    }

    #[test]
    fn another_session_hears_nothing() {
        let (mut reset, run) = approving();
        let answer: Answer = Ok(ResetEnd::Reset);
        assert_eq!(reset.finished(run, Some("OTHER"), answer), Next::Nothing);
    }

    #[test]
    fn a_question_that_gave_way_calls_the_reset_off() {
        let mut reset = IdentityReset::default();
        reset.open("DEVICE".into());
        let run = reset.begin().unwrap();
        assert!(!reset.cancel());
        assert_eq!(reset.begun(run, Some("DEVICE"), approve()), Next::CallOff);
    }
}
