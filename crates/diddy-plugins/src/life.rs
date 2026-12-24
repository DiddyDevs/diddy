//! What is known of a plugin's instance: whether it runs, whether it knows of the user's call,
//! and with that whether anything still needs it.

/// The notes of the manager on one plugin. An instance that is gone knows nothing any more, so
/// the next one hears of the call again.
#[derive(Clone, Debug, Default)]
pub(crate) struct Life {
    running: bool,
    told_call: bool,
}

impl Life {
    pub fn started(&mut self) {
        *self = Self {
            running: true,
            told_call: false,
        };
    }

    /// Crashed, switched off or unloaded.
    pub fn stopped(&mut self) {
        *self = Self::default();
    }

    /// The running instance heard of the current call.
    pub fn call_started(&mut self) {
        self.told_call = true;
    }

    pub fn call_ended(&mut self) {
        self.told_call = false;
    }

    pub fn told_call(&self) -> bool {
        self.told_call
    }

    /// Whether the instance runs for nothing: outside a call only a `resident` plugin (see
    /// `EntryInfo::resident`) gets events.
    pub fn idle(&self, resident: bool, in_call: bool) -> bool {
        self.running && !resident && !in_call
    }
}

#[cfg(test)]
mod spec;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_running_plugin_that_waits_for_a_call_is_idle() {
        let mut life = Life::default();
        assert!(!life.idle(false, false));
        life.started();
        assert!(life.idle(false, false));
        assert!(!life.idle(true, false), "it has commands or reads messages");
        assert!(!life.idle(false, true));
    }

    #[test]
    fn a_new_instance_has_heard_nothing() {
        let mut life = Life::default();
        life.started();
        life.call_started();
        assert!(life.told_call());
        life.started();
        assert!(!life.told_call());
        life.call_started();
        life.stopped();
        assert!(!life.told_call());
    }
}
