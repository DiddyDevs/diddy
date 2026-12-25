//! The pinned messages of an open room. Two sides tell of them: the sync, and
//! the server's answer to a request of our own. The room's local state only
//! learns of our own change with the next sync, and either can come first.

#[cfg(test)]
mod spec;

/// The pinned event ids of a room, oldest pin first.
#[derive(Clone, Debug, Default)]
pub(crate) struct Pins {
    /// What the room shows; `None` until something is known.
    shown: Option<Vec<String>>,
    /// How often the local state was read, see [`Self::answered`].
    read: u32,
}

impl Pins {
    pub fn shown(&self) -> Option<&[String]> {
        self.shown.as_deref()
    }

    /// The room was opened, with `local` in its local state: `None` when that
    /// says nothing about pins. Whether something is known.
    pub fn opened(&mut self, local: Option<Vec<String>>) -> bool {
        self.read += 1;
        self.shown = local;
        self.shown.is_some()
    }

    /// The sync changed the pins in the local state to `local`; `None` when
    /// they were taken away as a whole. Whether what is shown changes.
    pub fn synced(&mut self, local: Option<Vec<String>>) -> bool {
        self.read += 1;
        self.show(local.unwrap_or_default())
    }

    /// To be taken before a request is sent, for [`Self::answered`].
    pub fn asked(&self) -> u32 {
        self.read
    }

    /// The server answered the request sent at `asked` that the pins are
    /// `ids`. The local state may know newer ones since, and if it does not,
    /// the sync still brings them. Whether what is shown changes.
    pub fn answered(&mut self, asked: u32, ids: Vec<String>) -> bool {
        self.read == asked && self.show(ids)
    }

    fn show(&mut self, ids: Vec<String>) -> bool {
        let changed = self.shown.as_ref() != Some(&ids);
        self.shown = Some(ids);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_pin_of_someone_else_shows() {
        let mut pins = Pins::default();
        assert!(!pins.opened(None), "nothing is known yet");
        assert_eq!(pins.shown(), None);
        assert!(pins.synced(Some(ids(&["$first"]))));
        assert_eq!(pins.shown(), Some(&*ids(&["$first"])));
        assert!(!pins.synced(Some(ids(&["$first"]))), "shows already");
        assert!(pins.synced(None));
        assert_eq!(pins.shown(), Some(&[][..]));
    }

    #[test]
    fn our_own_change_shows_before_the_sync_brings_it() {
        let mut pins = Pins::default();
        assert!(pins.opened(Some(ids(&["$a"]))));
        let asked = pins.asked();
        assert!(pins.answered(asked, ids(&["$a", "$b"])));
        assert!(!pins.synced(Some(ids(&["$a", "$b"]))));
        assert_eq!(pins.shown(), Some(&*ids(&["$a", "$b"])));
    }

    #[test]
    fn a_late_answer_does_not_undo_what_the_sync_brought() {
        let mut pins = Pins::default();
        pins.opened(Some(Vec::new()));
        let asked = pins.asked();
        pins.synced(Some(ids(&["$ours"])));
        pins.synced(Some(ids(&["$ours", "$theirs"])));
        assert!(!pins.answered(asked, ids(&["$ours"])));
        assert_eq!(pins.shown(), Some(&*ids(&["$ours", "$theirs"])));
    }
}
