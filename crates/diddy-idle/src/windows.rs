//! `GetLastInputInfo`: the tick count of the last input of this session.

// The only unsafe code in the workspace; see Cargo.toml.
#![allow(unsafe_code)]

use std::time::Duration;

use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};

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
