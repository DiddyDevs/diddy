//! Being taken to a room or space that is not there yet: after Accept, Join or Create the server
//! has to answer, and then the list has to catch up. The user's latest word counts: asking for
//! something else, or going somewhere else, ends the wait, and the room then only shows in the list.

/// One request of the user's, to hand back once the server has answered it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ticket(u64);

/// A room or space to open as soon as it is listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub id: String,
    /// Whether the rail moves to where it is listed.
    pub reveal: bool,
}

/// Where a clicked notification leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub room: String,
    /// The message to show there; `None` for the end of the room.
    pub event: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct WaitingRoom {
    /// Counts what makes an earlier request moot.
    turn: u64,
    wanted: Option<Wanted>,
    /// A notification may precede both login and the first room list.
    notification: Option<Notice>,
}

impl WaitingRoom {
    pub fn is_idle(&self) -> bool {
        self.wanted.is_none() && self.notification.is_none()
    }

    /// The user asks for something that ends in a room or space, and the server has to answer
    /// first. Replaces the wait before.
    pub fn ask(&mut self) -> Ticket {
        self.left();
        Ticket(self.turn)
    }

    /// The user chose a room, space or page.
    pub fn left(&mut self) {
        self.turn += 1;
        self.wanted = None;
        self.notification = None;
    }

    /// Recheck both the navigation and the running session after acquiring
    /// the account locks. No core may change foreground status before this.
    pub fn can_promote(&self, ticket: Ticket, available: bool) -> bool {
        available && self.is_current(ticket)
    }

    pub fn notify_room(&mut self, room: String, event: Option<String>) {
        self.left();
        self.notification = Some(Notice { room, event });
    }

    /// Consume the click only when its destination can be resolved.
    pub fn take_notification<T>(
        &mut self,
        resolve: impl FnOnce(&str) -> Option<T>,
    ) -> Option<(Notice, T)> {
        let destination = resolve(&self.notification.as_ref()?.room)?;
        Some((self.notification.take()?, destination))
    }

    /// Whether nothing has happened since the request that would make it moot.
    pub fn is_current(&self, ticket: Ticket) -> bool {
        ticket.0 == self.turn
    }

    /// The user wants to be in `id`. Returns whether it is `listed` and to be opened now;
    /// otherwise it is waited for.
    pub fn want(&mut self, id: &str, reveal: bool, listed: bool) -> bool {
        self.left();
        if listed {
            return true;
        }
        self.wanted = Some(Wanted {
            id: id.to_owned(),
            reveal,
        });
        false
    }

    /// The room to open now that the room list has changed, once.
    pub fn take_room(&mut self, listed: impl Fn(&str) -> bool) -> Option<Wanted> {
        self.wanted.take_if(|wanted| listed(&wanted.id))
    }

    /// The space to open now that the list of spaces has changed, once. A space is only ever
    /// revealed, not selected like a room.
    pub fn take_space(&mut self, listed: impl Fn(&str) -> bool) -> Option<String> {
        self.wanted
            .take_if(|space| space.reveal && listed(&space.id))
            .map(|space| space.id)
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(id: &str, reveal: bool) -> Option<Wanted> {
        Some(Wanted {
            id: id.to_owned(),
            reveal,
        })
    }

    #[test]
    fn a_new_click_cancels_the_room_wait_and_a_move_cancels_the_switch() {
        let mut waiting = WaitingRoom::default();
        waiting.notify_room("!old".into(), None);
        let background = waiting.ask();
        assert_eq!(waiting.take_notification(|_| Some(())), None);
        assert!(waiting.can_promote(background, true));
        assert!(!waiting.can_promote(background, false));
        let newer = waiting.ask();
        assert!(!waiting.can_promote(background, true));
        waiting.left();
        assert!(!waiting.can_promote(newer, true));
    }

    #[test]
    fn a_click_hands_over_its_message_once_the_room_is_there() {
        let mut waiting = WaitingRoom::default();
        waiting.notify_room("!a".into(), Some("$mention".into()));
        assert_eq!(waiting.take_notification(|_| None::<()>), None);
        let (notice, ()) = waiting.take_notification(|_| Some(())).unwrap();
        assert_eq!(notice.room, "!a");
        assert_eq!(notice.event.as_deref(), Some("$mention"));
        assert_eq!(waiting.take_notification(|_| Some(())), None);
    }

    #[test]
    fn a_room_waited_for_is_opened_once_when_it_is_listed() {
        let mut waiting = WaitingRoom::default();
        assert!(!waiting.want("!a", true, false));
        assert_eq!(waiting.take_room(|_| false), None);
        assert_eq!(waiting.take_room(|id| id == "!a"), wanted("!a", true));
        assert_eq!(waiting.take_room(|_| true), None);
    }

    #[test]
    fn a_listed_room_is_opened_at_once_and_not_again() {
        let mut waiting = WaitingRoom::default();
        assert!(waiting.want("!a", true, true));
        assert_eq!(waiting.take_room(|_| true), None);
    }

    #[test]
    fn going_elsewhere_ends_the_wait() {
        let mut waiting = WaitingRoom::default();
        waiting.want("!a", true, false);
        waiting.left();
        assert_eq!(waiting.take_room(|_| true), None);
        assert_eq!(waiting.take_space(|_| true), None);
    }

    #[test]
    fn going_elsewhere_before_the_server_answers_makes_the_request_moot() {
        let mut waiting = WaitingRoom::default();
        let ticket = waiting.ask();
        assert!(waiting.is_current(ticket));
        waiting.left();
        assert!(!waiting.is_current(ticket));
    }

    #[test]
    fn a_newer_request_replaces_the_one_before() {
        let mut waiting = WaitingRoom::default();
        let first = waiting.ask();
        waiting.want("!a", true, false);
        let second = waiting.ask();
        assert!(!waiting.is_current(first));
        assert!(waiting.is_current(second));
        assert_eq!(waiting.take_room(|_| true), None);
    }

    #[test]
    fn opening_something_else_makes_the_request_moot() {
        let mut waiting = WaitingRoom::default();
        let ticket = waiting.ask();
        waiting.want("!other", true, false);
        assert!(!waiting.is_current(ticket));
    }

    #[test]
    fn a_space_is_taken_from_the_spaces_only_when_it_is_revealed() {
        let mut waiting = WaitingRoom::default();
        waiting.want("!s", true, false);
        assert_eq!(waiting.take_space(|id| id == "!s"), Some("!s".to_owned()));

        waiting.want("!dm", false, false);
        assert_eq!(waiting.take_space(|_| true), None);
        assert_eq!(waiting.take_room(|_| true), wanted("!dm", false));
    }
}
