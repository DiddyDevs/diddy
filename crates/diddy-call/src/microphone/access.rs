//! Asks the system whether Diddy may use the microphone, where it can tell:
//! the privacy settings of Windows, macOS and iOS.

// AVFoundation is Objective-C, whose calls are `unsafe`.
#![cfg_attr(any(target_os = "macos", target_os = "ios"), allow(unsafe_code))]

use super::diagnosis::MicAccess;

/// What the system says now. Cheap enough to ask every second.
pub(crate) fn current() -> MicAccess {
    // A WAV file stands in for the microphone: there is nothing to ask for.
    #[cfg(feature = "test-control")]
    if crate::audio::test_input().is_some() {
        return MicAccess::Open;
    }
    #[cfg(target_os = "windows")]
    {
        use windows_registry::{CURRENT_USER, LOCAL_MACHINE};
        const MICROPHONE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
        let read = |key: &windows_registry::Key, path: &str| {
            key.open(path).and_then(|key| key.get_string("Value")).ok()
        };
        windows_access(&[
            // Microphone access of the device, of the user, and of desktop
            // apps.
            read(LOCAL_MACHINE, MICROPHONE),
            read(CURRENT_USER, MICROPHONE),
            read(CURRENT_USER, &format!(r"{MICROPHONE}\NonPackaged")),
        ])
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
        // SAFETY: a constant of AVFoundation.
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return MicAccess::Open;
        };
        // SAFETY: only asks, and shows no dialog.
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
        mac_access(status.0)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "ios")))]
    {
        MicAccess::Open
    }
}

/// Windows keeps desktop apps from the microphone when any of its switches
/// says "Deny". One that is not there says nothing.
#[cfg(any(target_os = "windows", test))]
fn windows_access(switches: &[Option<String>]) -> MicAccess {
    let denied = switches
        .iter()
        .flatten()
        .any(|value| value.eq_ignore_ascii_case("deny"));
    if denied {
        MicAccess::BlockedForDesktopApps
    } else {
        MicAccess::Open
    }
}

/// `AVAuthorizationStatus`: not determined (0, the system will ask), restricted
/// (1), denied (2) or authorized (3).
#[cfg(any(target_os = "macos", target_os = "ios", test))]
fn mac_access(status: isize) -> MicAccess {
    match status {
        1 | 2 => MicAccess::Refused,
        _ => MicAccess::Open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_windows_switch_set_to_deny_blocks_desktop_apps() {
        let value = |v: &str| Some(v.to_owned());
        assert_eq!(
            windows_access(&[value("Allow"), value("Allow"), value("Allow")]),
            MicAccess::Open
        );
        assert_eq!(
            windows_access(&[value("Allow"), value("Allow"), value("Deny")]),
            MicAccess::BlockedForDesktopApps
        );
        assert_eq!(
            windows_access(&[value("Deny"), None, None]),
            MicAccess::BlockedForDesktopApps
        );
        assert_eq!(windows_access(&[None, None, None]), MicAccess::Open);
    }

    #[test]
    fn macos_refuses_when_denied_or_restricted() {
        assert_eq!(mac_access(0), MicAccess::Open);
        assert_eq!(mac_access(1), MicAccess::Refused);
        assert_eq!(mac_access(2), MicAccess::Refused);
        assert_eq!(mac_access(3), MicAccess::Open);
    }
}
