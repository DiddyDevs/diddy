//! Why the microphone of the call does not work (`micProblem.ts` of the
//! previous client), and when to open it again.

use std::time::{Duration, Instant};

use crate::view::MicProblem;

/// What the system says about Diddy using the microphone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
// Linux has no such setting, so there it is always `Open`.
#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
pub(crate) enum MicAccess {
    /// Allowed, or the system has no such setting (Linux) or has not asked
    /// yet.
    #[default]
    Open,
    /// Windows' privacy settings keep desktop apps away from it.
    BlockedForDesktopApps,
    /// Diddy itself was refused (macOS).
    Refused,
}

/// Why opening the microphone failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    NoMicrophone,
    /// The device is there but cannot be had.
    Unavailable,
    /// Anything else, in the system's words.
    Other(String),
}

impl OpenFailure {
    /// ALSA calls a missing device unavailable, like a busy one, so on a
    /// computer without any recording device it is missing.
    pub(crate) fn given_hardware(self, has_microphone: bool) -> Self {
        match self {
            Self::Unavailable if !has_microphone => Self::NoMicrophone,
            failure => failure,
        }
    }

    fn problem(&self) -> MicProblem {
        let Self::Other(message) = self else {
            return match self {
                Self::NoMicrophone => MicProblem::Missing,
                _ => MicProblem::Busy,
            };
        };
        let message = message.to_lowercase();
        let says = |words: &[&str]| words.iter().any(|word| message.contains(word));
        // `E_ACCESSDENIED` of Windows and `EACCES` of Linux.
        if says(&["denied", "0x80070005"]) {
            MicProblem::Denied
        // `ENODEV` and `ENOENT` of Linux, "element not found" of Windows.
        } else if says(&["no such device", "no such file", "0x80070490"]) {
            MicProblem::Missing
        // It is there and does not open: another app holds it, or its driver
        // fails.
        } else {
            MicProblem::Busy
        }
    }
}

/// Whether ALSA's device list (`/proc/asound/pcm`) has anything that records.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn lists_capture_device(pcm: &str) -> bool {
    pcm.lines().any(|device| device.contains(": capture "))
}

/// The problem to tell the user about, if any. What the system forbids
/// explains everything else, so it comes first.
pub(crate) fn problem(
    access: MicAccess,
    failure: Option<&OpenFailure>,
    stuck: bool,
    processing_failing: bool,
) -> Option<MicProblem> {
    match access {
        MicAccess::BlockedForDesktopApps => return Some(MicProblem::Blocked),
        MicAccess::Refused => return Some(MicProblem::Denied),
        MicAccess::Open => {}
    }
    if let Some(failure) = failure {
        Some(failure.problem())
    } else if stuck {
        // It opens and delivers nothing.
        Some(MicProblem::Busy)
    } else if processing_failing {
        Some(MicProblem::Processing)
    } else {
        None
    }
}

/// A microphone that delivers nothing, not even silence, for this long is
/// opened again.
const QUIET_BEFORE_REOPEN: Duration = Duration::from_secs(3);
/// Opening it again waits longer each time that did not help, up to this.
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// Notices a microphone that has stopped delivering.
pub(crate) struct Watchdog {
    /// When it last delivered, or was last opened.
    since: Instant,
    /// Times it was opened again without a frame since.
    attempts: u32,
}

impl Watchdog {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            since: now,
            attempts: 0,
        }
    }

    /// Frames arrived.
    pub(crate) fn heard(&mut self, now: Instant) {
        self.since = now;
        self.attempts = 0;
    }

    /// Whether to open the microphone again now. Saying yes counts as doing
    /// it.
    pub(crate) fn reopen_due(&mut self, now: Instant) -> bool {
        let wait = (QUIET_BEFORE_REOPEN * (1 << self.attempts.min(4))).min(LONGEST_WAIT);
        if now.duration_since(self.since) < wait {
            return false;
        }
        self.since = now;
        self.attempts += 1;
        true
    }

    /// Opening it again has not brought a frame, more than once.
    pub(crate) fn is_stuck(&self) -> bool {
        self.attempts > 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(failure: OpenFailure) -> Option<MicProblem> {
        problem(MicAccess::Open, Some(&failure), false, false)
    }

    fn other(message: &str) -> Option<MicProblem> {
        failed(OpenFailure::Other(message.to_owned()))
    }

    #[test]
    fn a_failure_to_open_is_named() {
        assert_eq!(failed(OpenFailure::NoMicrophone), Some(MicProblem::Missing));
        assert_eq!(failed(OpenFailure::Unavailable), Some(MicProblem::Busy));
        assert_eq!(
            other("could not open the microphone: Access is denied. (0x80070005)"),
            Some(MicProblem::Denied)
        );
        assert_eq!(
            other("ALSA function 'snd_pcm_open' failed with error 'Permission denied (13)'"),
            Some(MicProblem::Denied)
        );
        assert_eq!(
            other("ALSA function 'snd_pcm_open' failed with error 'No such device (19)'"),
            Some(MicProblem::Missing)
        );
        assert_eq!(
            other("could not open the microphone: The device is in use. (0x8889000A)"),
            Some(MicProblem::Busy)
        );
        assert_eq!(other("something nobody has seen"), Some(MicProblem::Busy));
    }

    #[test]
    fn an_unavailable_device_on_a_computer_without_one_is_missing() {
        let unavailable = OpenFailure::Unavailable;
        assert_eq!(
            unavailable.clone().given_hardware(false),
            OpenFailure::NoMicrophone
        );
        assert_eq!(unavailable.clone().given_hardware(true), unavailable);
        let refused = OpenFailure::Other("permission denied".into());
        assert_eq!(refused.clone().given_hardware(false), refused);
        assert!(lists_capture_device(
            "00-00: ALC892 Analog : ALC892 Analog : playback 1 : capture 1\n"
        ));
        assert!(!lists_capture_device(
            "00-03: HDMI 0 : HDMI 0 : playback 1\n"
        ));
        assert!(!lists_capture_device(""));
    }

    #[test]
    fn what_the_system_forbids_comes_first() {
        let missing = OpenFailure::NoMicrophone;
        assert_eq!(
            problem(MicAccess::BlockedForDesktopApps, Some(&missing), true, true),
            Some(MicProblem::Blocked)
        );
        // Also when the microphone opens: it then delivers silence.
        assert_eq!(
            problem(MicAccess::Refused, None, false, false),
            Some(MicProblem::Denied)
        );
    }

    #[test]
    fn a_microphone_that_works_has_no_problem() {
        assert_eq!(problem(MicAccess::Open, None, false, false), None);
        assert_eq!(
            problem(MicAccess::Open, None, true, false),
            Some(MicProblem::Busy)
        );
        assert_eq!(
            problem(MicAccess::Open, None, false, true),
            Some(MicProblem::Processing)
        );
    }

    #[test]
    fn a_quiet_microphone_is_opened_again_less_and_less_often() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut watchdog = Watchdog::new(start);
        assert!(!watchdog.reopen_due(at(2)));
        assert!(watchdog.reopen_due(at(3)));
        assert!(!watchdog.is_stuck());
        // The second try comes after six more seconds.
        assert!(!watchdog.reopen_due(at(8)));
        assert!(watchdog.reopen_due(at(9)));
        assert!(watchdog.is_stuck());
        assert!(!watchdog.reopen_due(at(20)));
        assert!(watchdog.reopen_due(at(21)));
        let mut last = 21;
        for _ in 0..10 {
            assert!(!watchdog.reopen_due(at(last + 23)));
            last += 30;
            assert!(watchdog.reopen_due(at(last)), "never rarer than this");
        }
    }

    #[test]
    fn frames_set_the_watchdog_back() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut watchdog = Watchdog::new(start);
        for second in 1..60 {
            watchdog.heard(at(second));
            assert!(!watchdog.reopen_due(at(second)));
        }
        assert!(watchdog.reopen_due(at(62)));
        watchdog.heard(at(63));
        assert!(!watchdog.is_stuck());
        assert!(watchdog.reopen_due(at(66)), "back to three seconds");
    }
}
