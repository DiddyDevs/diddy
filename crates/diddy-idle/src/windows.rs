//! `GetLastInputInfo`: the tick count of the last input of this session. And a power request
//! to keep the display on.

// See Cargo.toml.
#![allow(unsafe_code)]

use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Power::{
    PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerSetRequest,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::core::PWSTR;

pub struct Source;

impl Source {
    pub fn new(_threshold: Duration) -> Result<Self, String> {
        Ok(Self)
    }

    pub fn is_idle(&self, threshold: Duration) -> Option<bool> {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: `info` is a valid `LASTINPUTINFO` with `cbSize` set, which is all the call needs.
        if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
            return None;
        }
        // SAFETY: takes no arguments and has no preconditions.
        let now = unsafe { GetTickCount() };
        // Both are 32-bit millisecond tick counts that wrap together after about 49 days.
        let idle = Duration::from_millis(u64::from(now.wrapping_sub(info.dwTime)));
        Some(idle >= threshold)
    }
}

pub struct ScreenOn {
    request: HANDLE,
    /// The text the request was made with, which has to live as long as it does.
    _reason: Vec<u16>,
}

// SAFETY: the handle of a power request may be used and closed on any thread.
unsafe impl Send for ScreenOn {}

impl ScreenOn {
    pub fn new(reason: &str) -> Result<Self, String> {
        let mut reason: Vec<u16> = reason.encode_utf16().chain([0]).collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: PWSTR(reason.as_mut_ptr()),
            },
        };
        // SAFETY: `context` and the string it points to are valid for the call.
        let request = unsafe { PowerCreateRequest(&context) }
            .map_err(|err| format!("cannot make a power request: {err}"))?;
        // Closes the handle from here on, also if setting the request fails.
        let held = Self {
            request,
            _reason: reason,
        };
        // SAFETY: the handle was just made and is open.
        unsafe { PowerSetRequest(held.request, PowerRequestDisplayRequired) }
            .map_err(|err| format!("cannot set the power request: {err}"))?;
        Ok(held)
    }
}

impl Drop for ScreenOn {
    fn drop(&mut self) {
        // SAFETY: the handle is open until it is closed below.
        if let Err(err) = unsafe { PowerClearRequest(self.request, PowerRequestDisplayRequired) } {
            tracing::debug!("cannot clear the power request: {err}");
        }
        // SAFETY: the handle is closed once, here.
        if let Err(err) = unsafe { CloseHandle(self.request) } {
            tracing::debug!("cannot close the power request: {err}");
        }
    }
}
