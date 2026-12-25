//! Which sound devices this crate has open. A phone lets an app have them one way at a time, so
//! whoever changes that has to know.

use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    /// Something of the app is heard.
    Speakers,
    /// A voice message is recorded.
    Microphone,
}

static OPEN: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

pub fn in_use(device: Device) -> bool {
    OPEN[device as usize].load(Ordering::Relaxed) > 0
}

/// Counts as using the device until it is dropped.
pub(crate) struct Using(Device);

impl Using {
    pub fn new(device: Device) -> Self {
        OPEN[device as usize].fetch_add(1, Ordering::Relaxed);
        Self(device)
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        OPEN[self.0 as usize].fetch_sub(1, Ordering::Relaxed);
    }
}
