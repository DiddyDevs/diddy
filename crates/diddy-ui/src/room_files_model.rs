//! The files attached in the rooms that are not open. Like its draft they stay
//! with their room, but only as long as the app runs and the account is on
//! screen: nothing of them is written to the disk.

use std::path::PathBuf;

/// Most rooms that keep files; those left longest ago lose them beyond that.
const MAX_ROOMS: usize = 20;
/// Most bytes kept of pasted pictures, which are nowhere but in memory. The
/// room left last keeps its own whatever they weigh.
const MAX_HELD: u64 = 64 * 1024 * 1024;

/// What waits in one room.
#[derive(Clone, Debug)]
pub struct Waiting<F> {
    pub files: Vec<F>,
    /// Picked in the file dialog while the room was not open; attached once it
    /// is.
    pub picked: Vec<PathBuf>,
    /// Bytes of `files` that are only in memory.
    held: u64,
}

impl<F> Default for Waiting<F> {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            picked: Vec::new(),
            held: 0,
        }
    }
}

/// The files of the rooms that are not open, the room left last at the end.
#[derive(Clone, Debug)]
pub struct RoomFiles<F> {
    rooms: Vec<(String, Waiting<F>)>,
}

impl<F> Default for RoomFiles<F> {
    fn default() -> Self {
        Self { rooms: Vec::new() }
    }
}

impl<F> RoomFiles<F> {
    /// `room` is left with `files`, of which `held` bytes are only in memory.
    pub fn leave(&mut self, room: &str, files: Vec<F>, held: u64) {
        if files.is_empty() {
            return;
        }
        let waiting = Waiting {
            files,
            held,
            ..Waiting::default()
        };
        if let Some(at) = self.rooms.iter().position(|(id, _)| id == room) {
            self.rooms.remove(at);
        }
        self.rooms.push((room.to_owned(), waiting));
        self.trim();
    }

    /// `room` opens: what waited in it.
    pub fn enter(&mut self, room: &str) -> Waiting<F> {
        match self.rooms.iter().position(|(id, _)| id == room) {
            Some(at) => self.rooms.remove(at).1,
            None => Waiting::default(),
        }
    }

    /// The file dialog that was opened in `room` came back with `paths`. They
    /// are returned if that is the `open` room, else they wait for it.
    pub fn picked(
        &mut self,
        room: Option<&str>,
        open: Option<&str>,
        paths: Vec<PathBuf>,
    ) -> Vec<PathBuf> {
        let Some(room) = room.filter(|_| room != open) else {
            return paths;
        };
        let mut waiting = self.enter(room);
        waiting.picked.extend(paths);
        self.rooms.push((room.to_owned(), waiting));
        self.trim();
        Vec::new()
    }

    /// Forgets the files of the rooms that are not `known` any more.
    pub fn retain(&mut self, known: impl Fn(&str) -> bool) {
        self.rooms.retain(|(room, _)| known(room));
    }

    pub fn clear(&mut self) {
        self.rooms.clear();
    }

    fn trim(&mut self) {
        while self.rooms.len() > MAX_ROOMS {
            self.rooms.remove(0);
        }
        while self.rooms.iter().map(|(_, room)| room.held).sum::<u64>() > MAX_HELD {
            let last = self.rooms.len() - 1;
            match self.rooms[..last]
                .iter()
                .position(|(_, room)| room.held > 0)
            {
                Some(oldest) => self.rooms.remove(oldest),
                None => break,
            };
        }
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_stay_in_their_room() {
        let mut files = RoomFiles::default();
        files.leave("!a:x", vec!["one", "two"], 0);
        files.leave("!b:x", vec!["three"], 0);
        assert_eq!(files.enter("!c:x").files, Vec::<&str>::new());
        assert_eq!(files.enter("!a:x").files, ["one", "two"]);
        // They are on screen now, or sent by the time it is left again.
        assert_eq!(files.enter("!a:x").files, Vec::<&str>::new());
        assert_eq!(files.enter("!b:x").files, ["three"]);
    }

    #[test]
    fn a_picked_file_goes_to_the_room_the_dialog_was_opened_in() {
        let mut files = RoomFiles::<&str>::default();
        let path = || vec![PathBuf::from("cat.png")];
        assert_eq!(files.picked(Some("!a:x"), Some("!a:x"), path()), path());
        assert!(files.rooms.is_empty());
        assert!(files.picked(Some("!a:x"), Some("!b:x"), path()).is_empty());
        assert!(files.enter("!b:x").picked.is_empty());
        assert_eq!(files.enter("!a:x").picked, path());

        // It joins what was attached there before.
        files.leave("!a:x", vec!["one"], 0);
        files.picked(Some("!a:x"), None, path());
        let waiting = files.enter("!a:x");
        assert_eq!((waiting.files, waiting.picked), (vec!["one"], path()));
    }

    #[test]
    fn the_rooms_left_longest_ago_lose_their_files() {
        let mut files = RoomFiles::default();
        for n in 0..MAX_ROOMS + 1 {
            files.leave(&format!("!{n}:x"), vec![n], 0);
        }
        assert!(files.enter("!0:x").files.is_empty());
        assert_eq!(files.enter("!1:x").files, [1]);
    }

    #[test]
    fn pasted_pictures_do_not_fill_the_memory() {
        let mut files = RoomFiles::default();
        files.leave("!a:x", vec!["from the disk"], 0);
        files.leave("!b:x", vec!["pasted"], MAX_HELD);
        // Alone it may be as large as it is, it was in memory before.
        files.leave("!c:x", vec!["pasted later"], MAX_HELD + 1);
        assert_eq!(files.enter("!a:x").files, ["from the disk"]);
        assert!(files.enter("!b:x").files.is_empty());
        assert_eq!(files.enter("!c:x").files, ["pasted later"]);
    }

    #[test]
    fn leaving_a_room_again_replaces_its_waiting_files() {
        let mut files = RoomFiles::default();
        files.leave("!a:x", vec!["old"], 0);
        files.leave("!a:x", vec!["new"], 0);
        assert_eq!(files.enter("!a:x").files, ["new"]);
        assert!(files.enter("!a:x").files.is_empty());
    }

    #[test]
    fn a_room_that_is_gone_takes_its_files_along() {
        let mut files = RoomFiles::default();
        files.leave("!a:x", vec!["one"], 0);
        files.leave("!b:x", vec!["two"], 0);
        files.retain(|room| room == "!b:x");
        assert!(files.enter("!a:x").files.is_empty());
        assert_eq!(files.enter("!b:x").files, ["two"]);
    }
}
