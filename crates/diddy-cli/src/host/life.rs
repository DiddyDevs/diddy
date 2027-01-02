//! When the process without a window ends: once nobody has needed it for a while, or at once when
//! the desktop app wants the profile. What it has begun it finishes first.

#[cfg(test)]
mod spec;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Life {
    clients: usize,
    /// Requests whose answer is not written yet, among them the commands that run.
    unanswered: usize,
    /// Names the timer that runs since the process was last needed; an older one means nothing.
    idle: u32,
    leaving: bool,
}

impl Life {
    /// Somebody connects. `false`: too late, they have to look for another process.
    pub fn connect(&mut self) -> bool {
        if !self.leaving {
            self.clients += 1;
        }
        !self.leaving
    }

    pub fn disconnect(&mut self) {
        self.clients -= 1;
        self.idle += 1;
    }

    fn is_idle(&self) -> bool {
        self.clients == 0 && self.unanswered == 0
    }

    /// The number of the timer to start, if nobody needs the process now.
    pub fn idle_timer(&self) -> Option<u32> {
        (self.is_idle() && !self.leaving).then_some(self.idle)
    }

    pub fn idle_over(&mut self, timer: u32) {
        if self.is_idle() && timer == self.idle {
            self.leaving = true;
        }
    }

    /// The desktop app wants the profile, or somebody asked to stop.
    pub fn leave(&mut self) {
        self.leaving = true;
    }

    /// A request comes in. `false`: a command is not begun any more, so it can be sent again
    /// elsewhere. To say so is an answer as well, so [`Self::finish`] follows in any case.
    pub fn begin(&mut self) -> bool {
        self.unanswered += 1;
        !self.is_leaving()
    }

    /// The answer to a request is written, or nobody is there to read it any more.
    pub fn finish(&mut self) {
        self.unanswered -= 1;
        self.idle += 1;
    }

    pub fn is_leaving(&self) -> bool {
        self.leaving
    }

    /// Nothing holds the process any more.
    pub fn is_over(&self) -> bool {
        self.leaving && self.unanswered == 0
    }
}
