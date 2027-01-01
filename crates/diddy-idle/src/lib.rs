//! How long the user has been away from the computer, not just from Diddy.
//!
//! GPUI only sees input that reaches its own windows, so ten minutes spent in
//! another application would look like ten idle minutes. The operating system
//! knows better:
//!
//! | Platform | Source |
//! |---|---|
//! | Windows | `GetLastInputInfo` |
//! | macOS | `CGEventSourceSecondsSinceLastEventType` |
//! | Linux, X11 | the XScreenSaver extension |
//! | Linux, Wayland | the `ext-idle-notify-v1` protocol (KDE, wlroots compositors, COSMIC, Hyprland, niri and others) |
//! | Linux, GNOME on Wayland | `org.gnome.Mutter.IdleMonitor` on the session bus (mutter has no `ext-idle-notify-v1`) |
//!
//! [`SystemIdle::new`] returns `None` where none of these is available; the
//! caller then counts only the input Diddy receives itself.
//!
//! The other way round, [`keep_screen_on`] has the system treat the user as
//! present: the display stays on and the screen is not locked.
//!
//! | Platform | Means |
//! |---|---|
//! | Windows | a power request for the display |
//! | macOS | an `NSProcessInfo` activity that disables display sleep |
//! | Linux | the desktop portal's `Inhibit`, else `org.freedesktop.ScreenSaver` |

use std::time::Duration;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(target_os = "windows")]
use windows as platform;

/// A way to ask the operating system how long the user has been idle.
pub struct SystemIdle {
    threshold: Duration,
    source: platform::Source,
}

impl SystemIdle {
    /// Connects to the platform's idle source.
    ///
    /// `threshold` is the idle time the caller cares about. Where the source is
    /// a notification (Wayland), it is the time after which the compositor
    /// reports the user as away.
    pub fn new(threshold: Duration) -> Option<Self> {
        match platform::Source::new(threshold) {
            Ok(source) => Some(Self { threshold, source }),
            Err(reason) => {
                tracing::info!("system-wide idle time is not available: {reason}");
                None
            }
        }
    }

    /// Whether the user has had no keyboard, mouse or touch input anywhere on
    /// the computer for at least the threshold, or `None` if that cannot be
    /// read right now.
    pub fn is_idle(&self) -> Option<bool> {
        self.source.is_idle(self.threshold)
    }
}

/// Keeps the display on until dropped.
pub struct ScreenOn {
    _held: platform::ScreenOn,
}

/// Keeps the display from going dark and the screen from being locked for
/// want of input. `reason` is what the system shows for it. Blocks until the
/// system has answered.
pub fn keep_screen_on(reason: &str) -> Result<ScreenOn, String> {
    platform::ScreenOn::new(reason).map(|held| ScreenOn { _held: held })
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod platform {
    use std::time::Duration;

    pub struct Source;

    impl Source {
        pub fn new(_threshold: Duration) -> Result<Self, String> {
            Err("this platform has no idle source".to_owned())
        }

        pub fn is_idle(&self, _threshold: Duration) -> Option<bool> {
            None
        }
    }

    pub struct ScreenOn;

    impl ScreenOn {
        pub fn new(_reason: &str) -> Result<Self, String> {
            Err("this platform cannot be asked to keep the display on".to_owned())
        }
    }
}
