#[cfg(test)]
mod spec;

#[derive(Clone, Copy, Debug)]
pub(super) struct Submission<T> {
    pub field: T,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Completion {
    Ignore,
    Keep,
    Close,
    ShowError,
}

impl<T: Eq> Submission<T> {
    pub fn complete(self, current: Self, success: bool) -> Completion {
        if self.field != current.field {
            Completion::Ignore
        } else if self.revision != current.revision {
            Completion::Keep
        } else if success {
            Completion::Close
        } else {
            Completion::ShowError
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_submitted_revision_can_close_or_show_an_error() {
        let saved = Submission {
            field: 1,
            revision: 3,
        };
        assert_eq!(saved.complete(saved, true), Completion::Close);
        assert_eq!(saved.complete(saved, false), Completion::ShowError);
        let typed = Submission {
            revision: 4,
            ..saved
        };
        let reopened = Submission { field: 2, ..saved };
        for success in [true, false] {
            assert_eq!(saved.complete(typed, success), Completion::Keep);
            assert_eq!(saved.complete(reopened, success), Completion::Ignore);
        }
    }
}
