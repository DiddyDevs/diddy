//! The members offered for `@` and the request that loads them: one at a time
//! per composer. What is shown stays until newer members are here, so a busy
//! room does not close the menu under somebody who is typing a name. While
//! nobody is shown, the names already stored stand in for the answer.
use std::rc::Rc;

#[cfg(test)]
mod spec;

/// Whose members they are. Those of another place are never shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Place {
    pub account: String,
    pub room: String,
}

/// A reply keeps its allocation alive even across a reset and return to the
/// same room. Both the permissions and the members belong to this request.
#[derive(Clone, Debug)]
pub(super) struct Request(Rc<Place>);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    /// The members are on their way.
    Loading,
    /// They are here. A while has to pass before they are loaded again, or a
    /// busy room would have them loaded without a pause.
    Resting,
}

#[derive(Clone, Debug)]
pub(super) struct Load<M> {
    /// The latest one, also after it was answered.
    request: Option<Request>,
    phase: Phase,
    /// Something changed since the request was made, or it failed.
    stale: bool,
    members: Vec<M>,
    can_notify_room: bool,
}

impl<M> Default for Load<M> {
    fn default() -> Self {
        Self {
            request: None,
            phase: Phase::Idle,
            stale: false,
            members: Vec::new(),
            can_notify_room: false,
        }
    }
}

impl<M> Load<M> {
    pub(super) fn members(&self) -> &[M] {
        &self.members
    }

    /// Whether `@room` may be offered.
    pub(super) fn can_notify_room(&self) -> bool {
        self.can_notify_room
    }

    /// The request to make now, if one is due.
    pub(super) fn begin(&mut self, place: Place) -> Option<Request> {
        if self.request.as_ref().is_some_and(|known| *known.0 == place) {
            if self.phase != Phase::Idle || !self.stale {
                return None;
            }
        } else {
            self.members.clear();
            self.can_notify_room = false;
        }
        let request = Request(Rc::new(place));
        self.request = Some(request.clone());
        self.phase = Phase::Loading;
        self.stale = false;
        Some(request)
    }

    fn is_latest(&self, request: &Request) -> bool {
        self.request
            .as_ref()
            .is_some_and(|latest| Rc::ptr_eq(&latest.0, &request.0))
    }

    /// Whether an answer may be shown to who is `here` now.
    fn accepts(&self, request: &Request, here: Option<&Place>) -> bool {
        self.is_latest(request) && here == Some(&*request.0)
    }

    /// The permissions arrived. Returns whether that changes what is offered.
    pub(super) fn permit(
        &mut self,
        request: &Request,
        here: Option<&Place>,
        can_notify_room: bool,
    ) -> bool {
        if !self.accepts(request, here) || self.can_notify_room == can_notify_room {
            return false;
        }
        self.can_notify_room = can_notify_room;
        true
    }

    /// The names the store had when the request was made. They are part of the
    /// list at most, so they only fill a menu that shows nobody, also if they
    /// come after the answer. Returns whether they are shown now.
    pub(super) fn stored(
        &mut self,
        request: &Request,
        here: Option<&Place>,
        members: Vec<M>,
    ) -> bool {
        if !self.accepts(request, here) || !self.members.is_empty() {
            return false;
        }
        self.members = members;
        true
    }

    /// The members arrived, or `None` if they could not be loaded. Returns
    /// whether they are shown now; [`Self::rested`] is due a while later then.
    pub(super) fn answer(
        &mut self,
        request: &Request,
        here: Option<&Place>,
        members: Option<Vec<M>>,
    ) -> bool {
        if !self.is_latest(request) {
            return false;
        }
        match members {
            // A change meanwhile may not be in them: `stale` stays as it is.
            Some(members) if self.accepts(request, here) => {
                self.phase = Phase::Resting;
                self.members = members;
                true
            }
            // Asked again at the next key or sync. What is shown stays.
            _ => {
                self.phase = Phase::Idle;
                self.stale = true;
                false
            }
        }
    }

    /// The pause after an answer is over. Returns whether to load again.
    pub(super) fn rested(&mut self, request: &Request) -> bool {
        let over = self.is_latest(request) && self.phase == Phase::Resting;
        if over {
            self.phase = Phase::Idle;
        }
        over && self.stale
    }

    /// Sync changed something in `rooms`, or anywhere. Returns whether to load
    /// again now: not while a request is under way or just answered.
    pub(super) fn invalidate(&mut self, rooms: Option<&[String]>) -> bool {
        let Some(request) = &self.request else {
            return false;
        };
        if rooms.is_some_and(|ids| !ids.contains(&request.0.room)) {
            return false;
        }
        self.stale = true;
        self.phase == Phase::Idle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(account: &str) -> Place {
        Place {
            account: account.into(),
            room: "a".into(),
        }
    }

    #[test]
    fn a_sync_while_loading_keeps_the_request_and_asks_once_more() {
        let here = place("alice");
        let mut load = Load::default();
        let first = load.begin(here.clone()).unwrap();
        assert!(!load.invalidate(None));
        assert!(!load.invalidate(Some(&["a".into()])));
        assert!(load.begin(here.clone()).is_none());
        assert!(load.answer(&first, Some(&here), Some(vec!["bob"])));
        assert_eq!(load.members(), ["bob"]);

        // Typing on does not load during the pause, but after it.
        assert!(load.begin(here.clone()).is_none());
        assert!(load.rested(&first));
        let second = load.begin(here.clone()).unwrap();
        assert_eq!(load.members(), ["bob"]);
        assert!(load.answer(&second, Some(&here), Some(vec!["bob", "carol"])));
        assert_eq!(load.members(), ["bob", "carol"]);
        assert!(!load.rested(&second));
        assert!(load.begin(here).is_none());
    }

    #[test]
    fn a_sync_keeps_what_is_shown() {
        let here = place("alice");
        let mut load = Load::default();
        assert!(!load.invalidate(None));
        let first = load.begin(here.clone()).unwrap();
        assert!(load.permit(&first, Some(&here), true));
        assert!(!load.permit(&first, Some(&here), true));
        load.answer(&first, Some(&here), Some(vec!["bob"]));
        load.rested(&first);

        assert!(!load.invalidate(Some(&["b".into()])));
        assert!(load.begin(here.clone()).is_none());
        assert!(load.invalidate(Some(&["b".into(), "a".into()])));
        let second = load.begin(here.clone()).unwrap();
        assert_eq!(load.members(), ["bob"]);
        assert!(load.can_notify_room());

        // Neither does a failure take it away, and the next key asks again.
        assert!(!load.answer(&second, Some(&here), None));
        assert_eq!(load.members(), ["bob"]);
        assert!(load.can_notify_room());
        assert!(load.begin(here).is_some());
    }

    #[test]
    fn stored_names_only_fill_an_empty_menu() {
        let here = place("alice");
        let mut load = Load::default();
        let first = load.begin(here.clone()).unwrap();
        assert!(load.stored(&first, Some(&here), vec!["bob"]));
        assert_eq!(load.members(), ["bob"]);
        // The request is still under way.
        assert!(load.begin(here.clone()).is_none());
        assert!(load.answer(&first, Some(&here), Some(vec!["bob", "carol"])));
        assert_eq!(load.members(), ["bob", "carol"]);
        assert!(!load.stored(&first, Some(&here), vec!["bob"]));
        assert_eq!(load.members(), ["bob", "carol"]);

        let mut load = Load::default();
        let old = load.begin(here.clone()).unwrap();
        assert!(!load.stored(&old, Some(&place("bob")), vec!["carol"]));
        load.begin(place("bob")).unwrap();
        assert!(!load.stored(&old, Some(&here), vec!["carol"]));
        assert!(load.members().is_empty());
    }

    #[test]
    fn another_account_or_room_starts_empty() {
        let alice = place("alice");
        let other_room = Place {
            room: "b".into(),
            ..alice.clone()
        };
        for other in [place("bob"), other_room] {
            let mut load = Load::default();
            let first = load.begin(alice.clone()).unwrap();
            load.permit(&first, Some(&alice), true);
            load.answer(&first, Some(&alice), Some(vec!["carol"]));
            assert!(load.begin(other.clone()).is_some());
            assert!(load.members().is_empty());
            assert!(!load.can_notify_room());
            assert!(!load.permit(&first, Some(&other), true));
            assert!(!load.answer(&first, Some(&other), Some(vec!["carol"])));
            assert!(load.members().is_empty());
        }
    }

    #[test]
    fn returning_to_the_same_room_rejects_the_previous_visit() {
        let here = place("alice");
        let mut load = Load::<&str>::default();
        let old = load.begin(here.clone()).unwrap();
        let mut returned = Load::<&str>::default();
        let current = returned.begin(here.clone()).unwrap();
        assert!(!returned.accepts(&old, Some(&here)));
        assert!(returned.accepts(&current, Some(&here)));
    }
}
