//! One request per composer until sync invalidates its result.
use std::rc::Rc;

#[cfg(test)]
mod spec;

/// A reply keeps its allocation alive even across a reset and return to the
/// same room. Both the permissions and the members belong to this request.
#[derive(Clone, Debug)]
pub(super) struct Request(Rc<str>);

#[derive(Clone, Debug, Default)]
pub(super) struct Load(Option<Request>);

impl Load {
    pub(super) fn begin(&mut self, account: String) -> Option<Request> {
        if self.0.as_ref().is_some_and(|id| id.0.as_ref() == account) {
            return None;
        }
        let request = Request(Rc::from(account));
        self.0 = Some(request.clone());
        Some(request)
    }

    pub(super) fn accepts(&self, request: &Request, account: &str) -> bool {
        request.0.as_ref() == account
            && self
                .0
                .as_ref()
                .is_some_and(|id| Rc::ptr_eq(&id.0, &request.0))
    }

    pub(super) fn invalidate(&mut self, room: &str, rooms: Option<&[String]>) -> bool {
        if rooms.is_some_and(|ids| !ids.iter().any(|id| id == room)) {
            return false;
        }
        self.0.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_sync_and_more_typing_reuse_the_same_load() {
        let mut load = Load::default();
        let first = load.begin("alice".into()).unwrap();
        assert!(!load.invalidate("a", Some(&["b".into()])));
        assert!(load.begin("alice".into()).is_none());
        assert!(load.accepts(&first, "alice"));
        assert!(!load.accepts(&first, "bob"));
        let second = load.begin("bob".into()).unwrap();
        assert!(!load.accepts(&first, "alice"));
        assert!(load.invalidate("a", None));
        assert!(!load.accepts(&second, "bob"));
    }

    #[test]
    fn returning_to_the_same_room_rejects_the_previous_visit() {
        let mut load = Load::default();
        let old = load.begin("alice".into()).unwrap();
        let mut returned = Load::default();
        let current = returned.begin("alice".into()).unwrap();
        assert!(!returned.accepts(&old, "alice"));
        assert!(returned.accepts(&current, "alice"));
    }
}
