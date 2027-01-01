//! The read receipt a view asked for last. Requests can fail long after newer
//! ones were made, and only the newest one's failure says anything about it.

#[cfg(test)]
mod spec;

/// Names one request, to say which one failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

#[derive(Clone, Debug, Default)]
pub struct ReadRequests {
    target: Option<String>,
    asked: u64,
}

impl ReadRequests {
    /// The event asked for, which is not asked for again.
    pub fn target(&self) -> Option<&str> {
        self.target.as_deref()
    }

    /// A receipt for `target` is about to be asked for.
    pub fn ask(&mut self, target: Option<&str>) -> Ticket {
        self.asked += 1;
        self.target = target.map(str::to_owned);
        Ticket(self.asked)
    }

    /// The request of `ticket` failed. If it was the newest, the next click,
    /// scroll or activation asks again.
    pub fn failed(&mut self, ticket: Ticket) {
        if ticket.0 == self.asked {
            self.target = None;
        }
    }

    /// Another room is shown.
    pub fn forget(&mut self) {
        self.target = Default::default();
    }
}
