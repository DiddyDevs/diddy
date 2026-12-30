//! Which sound devices this crate has open. A phone lets an app have them one way at a time, so
//! whoever changes that has to know.

use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    /// Something of the app is heard.
    Speakers,
    /// A voice message is recorded.
    Microphone,
    /// Call capture, independent of voice messages and mic checks.
    #[cfg(any(target_os = "ios", test))]
    Call,
}

static OPEN: Open = Open::new();

#[derive(Debug, Default)]
struct Open([AtomicUsize; 3]);

impl Open {
    const fn new() -> Self {
        Self([const { AtomicUsize::new(0) }; 3])
    }

    fn in_use(&self, device: Device) -> bool {
        self.0[device as usize].load(Ordering::SeqCst) > 0
    }

    #[cfg(any(target_os = "ios", test))]
    fn feedback(&self) -> bool {
        self.in_use(Device::Call) && !self.in_use(Device::Microphone)
    }

    fn acquire(&self, device: Device) {
        self.0[device as usize].fetch_add(1, Ordering::SeqCst);
    }

    fn release(&self, device: Device, refresh: impl FnOnce()) {
        self.0[device as usize].fetch_sub(1, Ordering::SeqCst);
        if device != Device::Speakers {
            refresh();
        }
    }
}

pub fn in_use(device: Device) -> bool {
    OPEN.in_use(device)
}

#[cfg(target_os = "ios")]
static RELEASED: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

#[cfg(target_os = "ios")]
pub fn on_capture_release(released: fn()) {
    let _ = RELEASED.set(released);
}

#[cfg(target_os = "ios")]
pub fn call_capture() -> impl Drop {
    Using::new(Device::Call)
}

#[cfg(target_os = "ios")]
pub fn allow_capture_feedback() -> bool {
    OPEN.feedback()
}

/// Counts as using the device until it is dropped.
pub(crate) struct Using(Device);

impl Using {
    pub fn new(device: Device) -> Self {
        OPEN.acquire(device);
        Self(device)
    }
}

impl Drop for Using {
    fn drop(&mut self) {
        OPEN.release(self.0, || {
            #[cfg(target_os = "ios")]
            if let Some(released) = RELEASED.get() {
                released();
            }
        });
    }
}

#[cfg(test)]
mod spec;
