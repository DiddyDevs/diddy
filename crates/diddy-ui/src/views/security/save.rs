use std::rc::Rc;

use gpui::SharedString;

#[cfg(test)]
mod spec;

/// Each dialog starts with a fresh identity. A pending save keeps its old
/// allocation alive, so a later dialog or attempt cannot reuse it.
#[derive(Clone, Debug, Default)]
pub(super) struct Feedback {
    generation: Rc<()>,
    pub(super) result: Option<Result<SharedString, SharedString>>,
}

impl Feedback {
    pub(super) fn begin(&mut self) -> Rc<()> {
        self.result = None;
        self.generation = Rc::new(());
        self.generation.clone()
    }

    pub(super) fn finish(&mut self, attempt: &Rc<()>, result: Result<String, String>) -> bool {
        if !Rc::ptr_eq(&self.generation, attempt) {
            return false;
        }
        self.result = Some(result.map(Into::into).map_err(Into::into));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_key_rejects_delayed_success() {
        let old = Feedback::default().begin();
        let mut replacement = Feedback::default();
        assert!(!replacement.finish(&old, Ok("old".into())));
        assert!(replacement.result.is_none());
    }

    #[test]
    fn latest_failure_survives_earlier_success() {
        let mut save = Feedback::default();
        let first = save.begin();
        let second = save.begin();
        assert!(save.finish(&second, Err("full".into())));
        assert!(!save.finish(&first, Ok("old".into())));
        assert_eq!(save.result, Some(Err("full".into())));
    }

    #[test]
    fn cancelled_retry_clears_feedback_and_supersedes_pending_saves() {
        let mut save = Feedback::default();
        let first = save.begin();
        assert!(save.finish(&first, Ok("file".into())));
        assert_eq!(save.result, Some(Ok("file".into())));
        let pending = save.begin();
        // Cancellation drops the attempt without a completion.
        drop(save.begin());
        assert!(!save.finish(&pending, Ok("old".into())));
        assert!(save.result.is_none());
    }
}
