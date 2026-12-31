#[cfg(test)]
mod spec;

#[derive(Clone, Debug, Default)]
pub(super) struct Refreshes(u64);

#[derive(Clone, Copy, Debug)]
pub(super) struct Request {
    generation: u64,
    name_version: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Update {
    Ignore,
    KeepDraft,
    IncludeName,
}

impl Refreshes {
    pub(super) fn begin(&mut self, name_version: u64) -> Request {
        self.0 = self.0.wrapping_add(1);
        Request {
            generation: self.0,
            name_version,
        }
    }

    pub(super) fn update(&self, request: Request, name_version: u64) -> Update {
        if request.generation != self.0 {
            Update::Ignore
        } else if request.name_version != name_version {
            Update::KeepDraft
        } else {
            Update::IncludeName
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_name_receives_initial_value() {
        let mut loads = Refreshes::default();
        let initial = loads.begin(0);
        assert_eq!(loads.update(initial, 0), Update::IncludeName);
    }

    #[test]
    fn typing_during_load_preserves_draft_but_refreshes_account() {
        let mut loads = Refreshes::default();
        let request = loads.begin(3);
        assert_eq!(loads.update(request, 4), Update::KeepDraft);
    }

    #[test]
    fn older_reply_after_newer_reply_is_ignored_even_without_edits() {
        let mut loads = Refreshes::default();
        let older = loads.begin(0);
        let newer = loads.begin(0);
        assert_eq!(loads.update(newer, 0), Update::IncludeName);
        assert_eq!(loads.update(older, 0), Update::Ignore);
    }
}
