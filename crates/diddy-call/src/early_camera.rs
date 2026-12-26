//! The camera that is opened while a call connects, before its picture can be sent.
//!
//! Opening a camera takes about as long as connecting does, so a call joined with video starts
//! both at once. Until the camera is turned on, it is held here.

/// A camera opened ahead, with the device it was asked of (`None` is the system's default).
#[derive(Clone, Debug)]
pub(crate) struct EarlyCamera<C>(Option<(Option<String>, C)>);

impl<C> Default for EarlyCamera<C> {
    fn default() -> Self {
        Self(None)
    }
}

impl<C> EarlyCamera<C> {
    pub fn of(device: Option<String>, camera: C) -> Self {
        Self(Some((device, camera)))
    }

    /// The camera is turned on or off: whoever does either takes it, to send its picture or to
    /// close it.
    pub fn take(&mut self) -> Option<C> {
        self.0.take().map(|(_, camera)| camera)
    }

    /// `device` was picked: the camera opened ahead, to be closed, if it is another one.
    pub fn choose(&mut self, device: &Option<String>) -> Option<C> {
        self.0
            .take_if(|(held, _)| held != device)
            .map(|(_, camera)| camera)
    }
}

#[cfg(test)]
mod spec;
