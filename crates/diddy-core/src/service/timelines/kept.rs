//! What was read of a room, kept for the next time it is opened. The room can change while it is
//! being read, and word of that comes some time after the change itself. So what is read only
//! stays if the room was not [forgotten](Kept::forget) since the reading began.

/// From the beginning of a reading, for [`Kept::keep`] at its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::service) struct Ticket(u64);

#[derive(Clone, Debug)]
pub(in crate::service) struct Kept<T> {
    forgotten: u64,
    value: Option<T>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            forgotten: 0,
            value: None,
        }
    }
}

impl<T: Clone> Kept<T> {
    pub fn get(&self) -> Option<T> {
        self.value.clone()
    }

    /// To be taken before the first look at what will be kept.
    pub fn ticket(&self) -> Ticket {
        Ticket(self.forgotten)
    }

    /// Keeps what was read since `ticket` was taken, unless it may be out of date already.
    pub fn keep(&mut self, ticket: Ticket, value: T) {
        if ticket == self.ticket() {
            self.value = Some(value);
        }
    }

    /// The room changed, or may have.
    pub fn forget(&mut self) {
        self.forgotten += 1;
        self.value = None;
    }
}

#[cfg(test)]
mod spec;
